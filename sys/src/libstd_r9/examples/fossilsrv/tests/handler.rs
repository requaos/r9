//! End-to-end 9P conversations through `r9-9p` onto Fossil.

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{
    AuthorityKey, Domain, IssuerId, KeyId, RootPin, Serial, Uid,
};
use ds::idset64::IdSet64;
use ds::tpht::store::BoxedStore;
use fossil::dir::MAX_NAME;
use fossil::fs::{Fs, FsOptions};
use fossil::rbac::RbacEnforcer;
use fossilsrv::handler::{DEFAULT_CTL, FossilHandler};
use r9_9p::{
    Exts, FID_CURRENT, Msg, NOFID, NOTAG, Stat, VERSION, VERSION_EXTENDED, decode_ext_frame,
    encode_ext_msg, stat_check,
};
use r9_rbac::wire::scope_path_hash64;
use r9_rbac::{
    DecodedPolicy, PermMask, PolicyTables, PrincipalRecord, ProviderRecord, ScopeMode,
    ScopeRecord, ScopeRuleEntry, SigningParams, UserScopeOverride, decode_and_verify,
    encode_signed_policy,
};
use venti::blockdev::SparseDevice;
use venti::index::WORDS;
use venti::tag::BLOCK_SIZE;

const MIB: u64 = 1024 * 1024;
const MSIZE: u32 = 131_072;
const SEED: [u8; 32] = [0x42; 32];
const DIRECTORY_SEQ: u64 = 11;
const ANON_ROLE: u16 = 4;
const USERS: &[u8] = b"1001:glenda::\n";

type TestHandler = FossilHandler<SparseDevice, BoxedStore<WORDS>>;

fn options() -> FsOptions {
    FsOptions::new(64 * MIB, 4 * BLOCK_SIZE)
}

fn fresh() -> TestHandler {
    let fs = Fs::format(SparseDevice::new(64 * MIB), options()).expect("formats");
    FossilHandler::new(fs, options(), DEFAULT_CTL.to_vec(), None)
}

fn domain_hash() -> [u8; 16] {
    Domain::from_name("lab.r9").0
}

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn pin() -> RootPin {
    RootPin {
        domain: Domain::from_name("lab.r9"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([0x11; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&SEED),
        },
    }
}

fn directory() -> VerifiedDirectory<'static> {
    let pin = pin();
    let sig = directory::sign(&pin, DIRECTORY_SEQ, USERS, &SEED).unwrap();
    VerifiedDirectory::verify(&sig, USERS, &pin, DIRECTORY_SEQ).unwrap()
}

fn directory_signature() -> [u8; directory::HEADER_LEN] {
    directory::sign(&pin(), DIRECTORY_SEQ, USERS, &SEED).unwrap()
}

/// The policy's fixture: `/team` writable in stage 1, read-only in stage 2,
/// neither in stage 3; `/` is all-permitting for the native uid 1001.
fn tables(stage: u8) -> PolicyTables {
    let all = PermMask::ALL_V1;
    let read = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
    let write = read
        .union(PermMask::WRITE)
        .union(PermMask::CREATE)
        .union(PermMask::REMOVE)
        .union(PermMask::WSTAT);
    let team = match stage {
        1 => write,
        2 => read,
        _ => PermMask::WALK.union(PermMask::STAT),
    };
    let domain_hash = domain_hash();
    PolicyTables {
        domain_hash,
        anon_perm_ceiling: read,
        anon_role: Some(ANON_ROLE),
        providers: vec![ProviderRecord {
            provider_slot: 0,
            enabled: true,
            crl_fail_closed: true,
            provider_domain_hash: domain_hash,
            group_ceiling: IdSet64::new(),
            allowed_perm_ceiling: PermMask::ALL_V1,
            default_roles: Vec::new(),
            max_crl_staleness_sec: 300,
        }],
        claims: Vec::new(),
        scopes: vec![
            ScopeRecord {
                scope_id: 0,
                parent_scope_id: 0,
                canon_path: "/".to_string(),
                path_hash64: scope_path_hash64(&domain_hash, "/"),
                scope_mode: ScopeMode::PosixGroupSet,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 1,
                parent_scope_id: 0,
                canon_path: "/team".to_string(),
                path_hash64: scope_path_hash64(&domain_hash, "/team"),
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
        ],
        scope_role_rules: vec![
            ScopeRuleEntry { scope_id: 0, role_id: 1, allow: all, guard_deny: PermMask::EMPTY },
            ScopeRuleEntry {
                scope_id: 0,
                role_id: ANON_ROLE,
                allow: read,
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry { scope_id: 1, role_id: 1, allow: team, guard_deny: PermMask::EMPTY },
            ScopeRuleEntry {
                scope_id: 1,
                role_id: ANON_ROLE,
                allow: PermMask::WALK.union(PermMask::STAT),
                guard_deny: PermMask::EMPTY,
            },
        ],
        principals: vec![PrincipalRecord {
            provider_slot: 0,
            flags: 1,
            uid: uid(1001),
            mapped_uid: uid(1001),
            projected_groups: IdSet64::new(),
            active_roles: vec![1],
            overrides: vec![UserScopeOverride {
                scope_id: 1,
                allow: PermMask::EMPTY,
                deny: PermMask::EMPTY,
            }],
        }],
        projections: Vec::new(),
        quota: r9_rbac::quota::QuotaPolicy::default(),
    }
}

fn signed(stage: u8, seq: u64) -> (Vec<u8>, [u8; 32]) {
    let key = DalekEd25519.pubkey_from_seed(&SEED);
    let directories = directory();
    let bytes = encode_signed_policy(
        &DalekEd25519,
        &SEED,
        &tables(stage),
        &directories,
        &SigningParams {
            issuer_kid: 1,
            flags: 0,
            policy_seq: seq,
            issued_epoch: 1,
            min_valid_epoch: 1,
        },
    )
    .expect("encodes");
    (bytes, key)
}

fn policy(stage: u8, seq: u64) -> DecodedPolicy {
    let (bytes, _) = signed(stage, seq);
    let pin = pin();
    let directory = directory();
    decode_and_verify(&DalekEd25519, &bytes, &pin.domain.0, seq, 1, &pin, &directory)
        .expect("verifies")
}

fn prepared(stage: u8) -> TestHandler {
    let mut fs = Fs::format(SparseDevice::new(64 * MIB), options()).expect("formats");
    fs.mkdir(b"/team").unwrap();
    fs.create(b"/team/report").unwrap();
    fs.write(b"/team/report", 0, b"hello, fossil").unwrap();
    fs.attach_rbac_enforcer(RbacEnforcer::new(policy(stage, 1)));
    FossilHandler::new(fs, options(), DEFAULT_CTL.to_vec(), None)
}

/// A connection in memory: the client's requests and the server's answers.
#[derive(Default)]
struct Duplex {
    inbox: Vec<u8>,
    at: usize,
    outbox: Vec<u8>,
}

impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(self.inbox.len().saturating_sub(self.at));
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
        bytes.extend_from_slice(&request.to_vec().expect("the request encodes"));
    }
    bytes
}

fn talk(handler: &mut TestHandler, requests: &[Msg]) -> (io::Result<()>, Vec<Msg>) {
    let mut conn = Duplex { inbox: wire(requests), ..Duplex::default() };
    let outcome = r9_9p::serve(&mut conn, handler);
    let mut replies = Vec::new();
    let mut rest = conn.outbox.as_slice();
    while !rest.is_empty() {
        let (reply, took) = Msg::decode(rest).expect("a whole reply");
        replies.push(reply);
        rest = &rest[took..];
    }
    (outcome, replies)
}

fn version(tag: u16) -> Msg {
    Msg::Tversion { tag, msize: MSIZE, version: VERSION.to_vec() }
}

fn compound_ops(ops: &[Msg]) -> Vec<u8> {
    let mut stream = Vec::new();
    for op in ops {
        stream.extend_from_slice(&op.to_vec().expect("compound op encodes"));
    }
    stream
}

fn compound_results(bytes: &[u8]) -> Vec<Msg> {
    let mut results = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (msg, took) = Msg::decode(rest).expect("a compound result frame");
        results.push(msg);
        rest = &rest[took..];
    }
    results
}

fn extended_replies(bytes: &[u8]) -> Vec<(Msg, Exts)> {
    let mut replies = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        let frame = decode_ext_frame(&rest[..size]).expect("an extended frame");
        let message = Msg::decode_body(frame.typ, frame.tag, frame.body).expect("a frame body");
        replies.push((message, frame.exts));
        rest = &rest[size..];
    }
    replies
}

fn talk_extended(
    handler: &mut TestHandler,
    requests: &[Msg],
) -> (io::Result<()>, Msg, Vec<(Msg, Exts)>) {
    let mut inbox = Msg::Tversion { tag: NOTAG, msize: MSIZE, version: VERSION_EXTENDED.to_vec() }
        .to_vec()
        .expect("Tversion encodes");
    for request in requests {
        inbox.extend_from_slice(
            &encode_ext_msg(request, &Exts::default()).expect("extended request encodes"),
        );
    }
    let mut conn = Duplex { inbox, ..Duplex::default() };
    let outcome = r9_9p::serve(&mut conn, handler);
    let mut rest = conn.outbox.as_slice();
    let (version_reply, took) = Msg::decode(rest).expect("classic Rversion");
    rest = &rest[took..];
    (outcome, version_reply, extended_replies(rest))
}

fn attach(tag: u16, fid: u32, uname: &[u8]) -> Msg {
    Msg::Tattach { tag, fid, afid: NOFID, uname: uname.to_vec(), aname: Vec::new() }
}

fn walk(tag: u16, from: u32, to: u32, names: &[&[u8]]) -> Msg {
    Msg::Twalk { tag, fid: from, newfid: to, wname: names.iter().map(|n| n.to_vec()).collect() }
}

fn open(tag: u16, fid: u32, mode: u8) -> Msg {
    Msg::Topen { tag, fid, mode }
}

fn read(tag: u16, fid: u32, offset: i64, count: u32) -> Msg {
    Msg::Tread { tag, fid, offset, count }
}

fn create(tag: u16, fid: u32, name: &[u8], perm: u32, mode: u8) -> Msg {
    Msg::Tcreate { tag, fid, name: name.to_vec(), perm, mode }
}

fn clunk(tag: u16, fid: u32) -> Msg {
    Msg::Tclunk { tag, fid }
}

fn stat(tag: u16, fid: u32) -> Msg {
    Msg::Tstat { tag, fid }
}

fn remove(tag: u16, fid: u32) -> Msg {
    Msg::Tremove { tag, fid }
}

fn error(tag: u16, words: &str) -> Msg {
    Msg::Rerror { tag, ename: words.as_bytes().to_vec() }
}

fn data(reply: &Msg) -> &[u8] {
    match reply {
        Msg::Rread { data, .. } => data,
        other => panic!("expected Rread, got {other:?}"),
    }
}

fn stat_of(bytes: &[u8]) -> Stat {
    assert!(stat_check(bytes), "not one whole stat record");
    Stat::decode(bytes).expect("decodes").0
}

fn rstat_bytes(reply: &Msg) -> &[u8] {
    match reply {
        Msg::Rstat { stat, .. } => stat,
        other => panic!("expected Rstat, got {other:?}"),
    }
}

fn listing(handler: &mut TestHandler) -> Vec<Stat> {
    let requests = vec![
        version(NOTAG),
        attach(1, 0, b"1001"),
        open(2, 0, r9_9p::OREAD),
        read(3, 0, 0, MSIZE - 24),
    ];
    let (outcome, replies) = talk(handler, &requests);
    outcome.expect("the conversation ends cleanly");
    assert!(matches!(&replies[2], Msg::Ropen { .. }), "{replies:?}");
    let mut out = Vec::new();
    let mut rest = data(&replies[3]);
    while !rest.is_empty() {
        let (entry, took) = Stat::decode(rest).expect("a record");
        assert!(stat_check(&rest[..took]), "the record's size field");
        out.push(entry);
        rest = &rest[took..];
    }
    out
}

#[test]
fn create_write_read_stat_readdir_and_remove() {
    let mut handler = fresh();
    let requests = vec![
        version(NOTAG),
        attach(1, 0, b"1001"),
        create(2, 0, b"hello", 0o644, r9_9p::ORDWR),
        Msg::Twrite { tag: 3, fid: 0, offset: 0, data: b"hello, fossil".to_vec() },
        read(4, 0, 0, 100),
        stat(5, 0),
        clunk(6, 0),
        attach(7, 1, b"1001"),
        open(8, 1, r9_9p::OREAD),
        read(9, 1, 0, MSIZE - 24),
        clunk(10, 1),
        attach(11, 3, b"1001"),
        walk(12, 3, 2, &[b"hello"]),
        stat(13, 2),
        remove(14, 2),
    ];
    let (outcome, replies) = talk(&mut handler, &requests);
    outcome.expect("clean");
    assert_eq!(replies[3], Msg::Rwrite { tag: 3, count: 13 });
    assert_eq!(data(&replies[4]), b"hello, fossil");
    let file = stat_of(rstat_bytes(&replies[5]));
    assert_eq!(file.name, b"hello".to_vec());
    assert_eq!(file.length, 13);
    assert_eq!(file.mode, 0o644);
    assert!(!file.qid.is_dir());
    assert!(matches!(replies[6], Msg::Rclunk { .. }));
    let mut names = Vec::new();
    let mut rest = data(&replies[9]);
    while !rest.is_empty() {
        let (entry, took) = Stat::decode(rest).unwrap();
        assert!(stat_check(&rest[..took]));
        names.push(entry.name);
        rest = &rest[took..];
    }
    assert_eq!(names, vec![b"hello".to_vec(), b"adm".to_vec()]);
    let walked = stat_of(rstat_bytes(&replies[13]));
    assert_eq!(walked.name, b"hello".to_vec());
    assert_eq!(walked.length, 13);
    assert!(matches!(replies[14], Msg::Rremove { .. }));
    let after = listing(&mut handler);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].name, b"adm".to_vec());
    assert_eq!(handler.stats().creates, 1);
    assert_eq!(handler.stats().reads, 3);
}

#[test]
fn stat_records_answer_a_non_empty_muid_alongside_the_uid() {
    let mut handler = fresh();
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            create(2, 0, b"owned", 0o644, r9_9p::ORDWR),
            stat(3, 0),
            clunk(4, 0),
            attach(5, 1, b"1001"),
            walk(6, 1, 2, &[b"adm"]),
            stat(7, 2),
            walk(8, 2, 3, &[b"ctl"]),
            stat(9, 3),
        ],
    );
    outcome.expect("clean");
    for (tag, reply) in [(3, &replies[3]), (7, &replies[7]), (9, &replies[9])] {
        let entry = stat_of(rstat_bytes(reply));
        assert_eq!(entry.uid, b"1001".to_vec(), "tag {tag}: uid");
        assert_eq!(entry.muid, entry.uid, "tag {tag}: muid does not repeat the uid");
        assert!(!entry.muid.is_empty(), "tag {tag}: muid is empty");
    }
    let listed = listing(&mut handler);
    assert!(listed.len() >= 2, "{listed:?}");
    for entry in &listed {
        let name = String::from_utf8_lossy(&entry.name);
        assert_eq!(entry.uid, b"1001".to_vec(), "{name}: uid");
        assert_eq!(entry.muid, entry.uid, "{name}: muid does not repeat the uid");
        assert!(!entry.muid.is_empty(), "{name}: muid is empty");
    }
}

#[test]
fn a_2100_char_name_is_created_walked_listed_and_removed() {
    let mut handler = fresh();
    let name = vec![b'n'; 2_100];
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            create(2, 0, &name, 0o644, r9_9p::ORDWR),
            Msg::Twrite { tag: 3, fid: 0, offset: 0, data: b"long".to_vec() },
            stat(4, 0),
            clunk(5, 0),
        ],
    );
    outcome.expect("clean");
    let created = stat_of(rstat_bytes(&replies[4]));
    assert_eq!(created.name, name);
    assert_eq!(created.length, 4);
    assert!(matches!(replies[3], Msg::Rwrite { count: 4, .. }));

    let listed = listing(&mut handler);
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].name, name);
    assert_eq!(listed[1].name, b"adm".to_vec());

    let (outcome, replies) = talk(
        &mut handler,
        &[version(NOTAG), attach(1, 1, b"1001"), walk(2, 1, 2, &[&name]), stat(3, 2), remove(4, 2)],
    );
    outcome.expect("clean");
    let found = stat_of(rstat_bytes(&replies[3]));
    assert_eq!(found.name, name);
    assert!(matches!(replies[4], Msg::Rremove { .. }));
    let remaining = listing(&mut handler);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].name, b"adm".to_vec());
}

#[test]
fn a_16k_name_is_one_whole_stat_record_at_a_large_msize() {
    let mut handler = fresh();
    let name = vec![b'w'; MAX_NAME];
    let (outcome, replies) = talk(
        &mut handler,
        &[version(NOTAG), attach(1, 0, b"1001"), create(2, 0, &name, 0o644, r9_9p::ORDWR)],
    );
    outcome.expect("clean");
    assert!(matches!(replies[2], Msg::Rcreate { .. }), "{replies:?}");

    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 1, b"1001"),
            open(2, 1, r9_9p::OREAD),
            read(3, 1, 0, MSIZE - 24),
        ],
    );
    outcome.expect("clean");
    let bytes = data(&replies[3]);
    assert!(bytes.len() > MAX_NAME, "the listing is {} bytes", bytes.len());
    let (entry, took) = Stat::decode(bytes).expect("a record");
    assert!(stat_check(&bytes[..took]), "the 16 KiB name's record is whole");
    assert_eq!(entry.name.len(), MAX_NAME);
    assert_eq!(entry.name, name);
}

#[test]
fn snapshot_and_gc_keep_the_snapshot_and_sweep_the_unreferenced() {
    let mut handler = fresh();
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            create(2, 0, b"keep", 0o644, r9_9p::ORDWR),
            Msg::Twrite { tag: 3, fid: 0, offset: 0, data: b"keep me".to_vec() },
            clunk(4, 0),
            attach(5, 1, b"1001"),
            create(6, 1, b"gone", 0o644, r9_9p::ORDWR),
            Msg::Twrite { tag: 7, fid: 1, offset: 0, data: b"gone with the snapshot".to_vec() },
            clunk(8, 1),
            attach(9, 2, b"1001"),
            walk(10, 2, 3, &[b"adm", b"ctl"]),
            open(11, 3, r9_9p::OWRITE),
            Msg::Twrite { tag: 12, fid: 3, offset: 0, data: b"snap first\n".to_vec() },
            clunk(13, 3),
            attach(14, 4, b"1001"),
            create(15, 4, b"temp", 0o644, r9_9p::ORDWR),
            Msg::Twrite { tag: 16, fid: 4, offset: 0, data: b"ephemeral".to_vec() },
            clunk(17, 4),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[12], Msg::Rwrite { count: 11, .. }), "{replies:?}");
    let snap = {
        let fs = handler.fs().unwrap();
        let rows = fs.snapshots().unwrap();
        assert_eq!(rows.len(), 1);
        rows[0].clone()
    };
    assert_eq!(snap.name, b"first".to_vec());

    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 5, b"1001"),
            walk(2, 5, 6, &[b"gone"]),
            remove(3, 6),
            walk(4, 5, 7, &[b"temp"]),
            remove(5, 7),
            attach(6, 8, b"1001"),
            walk(7, 8, 9, &[b"adm", b"ctl"]),
            open(8, 9, r9_9p::OWRITE),
            Msg::Twrite { tag: 9, fid: 9, offset: 0, data: b"gc\n".to_vec() },
            clunk(10, 9),
            attach(11, 10, b"1001"),
            walk(12, 10, 11, &[b"adm", b"ctl"]),
            open(13, 11, r9_9p::OREAD),
            read(14, 11, 0, 4096),
            stat(15, 10),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[3], Msg::Rremove { .. }), "{replies:?}");
    assert!(matches!(replies[5], Msg::Rremove { .. }));
    assert!(matches!(replies[8], Msg::Ropen { .. }), "{replies:?}");
    assert!(matches!(replies[9], Msg::Rwrite { count: 3, .. }), "{replies:?}");
    let output = String::from_utf8_lossy(data(&replies[14])).to_string();
    assert!(output.contains("gc purged"), "{output}");
    let purged: u64 = output
        .split_whitespace()
        .skip_while(|word| *word != "purged")
        .nth(1)
        .and_then(|word| word.parse().ok())
        .expect("the purged count");
    assert!(purged > 0, "nothing was purged: {output}");
    assert!(output.contains("unsupported"), "{output} (a file has no TRIM)");
    assert_eq!(handler.stats().snaps, 1);
    assert_eq!(handler.stats().gcs, 1);

    let mut fs = handler.into_fs().expect("the handler keeps its filesystem");
    assert_eq!(fs.read(b"/keep", 0, &mut [0u8; 16]).unwrap(), 7);
    assert!(fs.lookup(b"/gone").is_err());
    assert!(fs.lookup(b"/temp").is_err());
    let view = fs.at(snap.root).expect("the snapshot opens");
    let mut buf = [0u8; 64];
    let n = view.read(b"/gone", 0, &mut buf).expect("the snapshot keeps the removed file");
    assert_eq!(&buf[..n], b"gone with the snapshot");
    assert_eq!(view.read(b"/keep", 0, &mut buf).unwrap(), 7);
}

#[test]
fn rbac_allows_reads_and_denies_writes_and_creates() {
    let mut handler = prepared(2);
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            walk(2, 0, 1, &[b"team", b"report"]),
            open(3, 1, r9_9p::OREAD),
            read(4, 1, 0, 64),
            clunk(5, 1),
            walk(6, 0, 2, &[b"team", b"report"]),
            open(7, 2, r9_9p::OWRITE),
            walk(8, 0, 3, &[b"team"]),
            create(9, 3, b"new", 0o644, r9_9p::ORDWR),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[2], Msg::Rwalk { .. }), "{replies:?}");
    assert!(matches!(replies[3], Msg::Ropen { .. }));
    assert_eq!(data(&replies[4]), b"hello, fossil");
    assert_eq!(replies[7], error(7, "permission denied"));
    assert!(matches!(replies[8], Msg::Rwalk { .. }));
    assert_eq!(replies[9], error(9, "permission denied"));
    assert!(handler.stats().denied >= 2);
}

#[test]
fn an_anonymous_connection_walks_but_cannot_read() {
    let mut handler = prepared(2);
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"anon"),
            walk(2, 0, 1, &[b"team"]),
            open(3, 1, r9_9p::OREAD),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[1], Msg::Rattach { .. }), "{replies:?}");
    assert!(matches!(replies[2], Msg::Rwalk { .. }));
    assert_eq!(replies[3], error(3, "permission denied"));
}

#[test]
fn a_connection_is_one_principal() {
    let mut handler = prepared(2);
    let (outcome, replies) =
        talk(&mut handler, &[version(NOTAG), attach(1, 0, b"1001"), attach(2, 1, b"1002")]);
    outcome.expect("clean");
    assert!(matches!(replies[1], Msg::Rattach { .. }));
    assert_eq!(replies[2], error(2, "connection already attached as another principal"));
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("fossilsrv-test-{tag}-{}-{nanos}", std::process::id()))
}

#[test]
fn a_live_reload_demotes_an_already_open_fid() {
    let mut handler = prepared(1);
    let dir = temp_dir("reload");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("policy.bin");
    let (bytes, key) = signed(3, 2);
    std::fs::write(&path, &bytes).unwrap();
    std::fs::write(format!("{}.pub", path.display()), key).unwrap();
    std::fs::write(dir.join("users"), USERS).unwrap();
    std::fs::write(dir.join("users.sig"), directory_signature()).unwrap();

    let command = format!("rbac-reload {}\n", path.display()).into_bytes();
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            walk(2, 0, 1, &[b"team", b"report"]),
            open(3, 1, r9_9p::OREAD),
            read(4, 1, 0, 64),
            walk(5, 0, 2, &[b"adm", b"ctl"]),
            open(6, 2, r9_9p::OWRITE),
            Msg::Twrite { tag: 7, fid: 2, offset: 0, data: command },
            read(8, 1, 0, 64),
            walk(9, 0, 3, &[b"team", b"report"]),
            open(10, 3, r9_9p::OREAD),
        ],
    );
    outcome.expect("clean");
    assert_eq!(data(&replies[4]), b"hello, fossil");
    assert!(matches!(replies[7], Msg::Rwrite { .. }), "{replies:?}");
    assert_eq!(replies[8], error(8, "permission denied"));
    assert_eq!(replies[10], error(10, "permission denied"));
    assert_eq!(handler.stats().reloads, 1);
    assert!(handler.stats().denied >= 2);

    drop(handler);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn wstat_renames_a_file_and_the_directory_lists_the_new_name() {
    let mut handler = fresh();
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            create(2, 0, b"before", 0o644, r9_9p::ORDWR),
            Msg::Twrite { tag: 3, fid: 0, offset: 0, data: b"renamed".to_vec() },
            clunk(4, 0),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[2], Msg::Rcreate { .. }));
    let rename = unauth_wstat(3, b"after", -1);
    let (outcome, replies) = talk(
        &mut handler,
        &[version(NOTAG), attach(1, 2, b"1001"), walk(2, 2, 3, &[b"before"]), rename, stat(4, 3)],
    );
    outcome.expect("clean");
    assert!(matches!(replies[2], Msg::Rwalk { .. }), "{replies:?}");
    assert!(matches!(replies[3], Msg::Rwstat { .. }), "{replies:?}");
    let after = stat_of(rstat_bytes(&replies[4]));
    assert_eq!(after.name, b"after".to_vec());
    let listed = listing(&mut handler);
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].name, b"after".to_vec());
    assert_eq!(listed[1].name, b"adm".to_vec());
}

fn unauth_wstat(fid: u32, name: &[u8], length: i64) -> Msg {
    let record = Stat {
        r#type: 0xffff,
        dev: 0xffff_ffff,
        qid: r9_9p::Qid::new(0xff, 0xffff_ffff, u64::MAX),
        mode: 0xffff_ffff,
        atime: 0xffff_ffff,
        mtime: 0xffff_ffff,
        length,
        name: name.to_vec(),
        ..Stat::default()
    };
    Msg::Twstat { fid, stat: record.to_vec().unwrap(), tag: 0 }
}

#[test]
fn the_control_file_is_listed_in_its_synthetic_directory() {
    let mut handler = fresh();
    let listed = listing(&mut handler);
    let names: Vec<Vec<u8>> = listed.iter().map(|entry| entry.name.clone()).collect();
    assert!(names.contains(&b"adm".to_vec()), "{names:?}");
    assert!(listed.iter().any(|entry| entry.name == b"adm" && entry.qid.is_dir()));

    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            walk(2, 0, 1, &[b"adm"]),
            open(3, 1, r9_9p::OREAD),
            read(4, 1, 0, MSIZE - 24),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[2], Msg::Rwalk { .. }), "{replies:?}");
    let mut rest = data(&replies[4]);
    let (entry, took) = Stat::decode(rest).unwrap();
    assert!(stat_check(&rest[..took]));
    assert_eq!(entry.name, b"ctl".to_vec());
    assert!(!entry.qid.is_dir());
    rest = &rest[took..];
    assert!(rest.is_empty());
}

#[test]
fn the_ctl_file_runs_stats_and_snap_commands() {
    let mut handler = fresh();
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            walk(2, 0, 1, &[b"adm", b"ctl"]),
            open(3, 1, r9_9p::ORDWR),
            Msg::Twrite { tag: 4, fid: 1, offset: 0, data: b"snap manual\nstats\n".to_vec() },
            read(5, 1, 0, 4096),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[3], Msg::Ropen { .. }), "{replies:?}");
    assert!(matches!(replies[4], Msg::Rwrite { .. }), "{replies:?}");
    let output = String::from_utf8_lossy(data(&replies[5])).to_string();
    assert!(output.contains("snap manual"), "{output}");
    assert!(output.contains("snapshots 1"), "{output}");
    assert!(output.contains("rbac seq none"), "{output}");
}

#[test]
fn ctl_clone_batches_alias_files_and_accepts_stream_offsets() {
    let mut handler = fresh();
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            create(2, 0, b"seed", 0o644, r9_9p::ORDWR),
            Msg::Twrite { tag: 3, fid: 0, offset: 0, data: b"shared bytes".to_vec() },
            clunk(4, 0),
            attach(5, 1, b"1001"),
            walk(6, 1, 2, &[b"adm", b"ctl"]),
            open(7, 2, r9_9p::ORDWR),
            Msg::Twrite { tag: 8, fid: 2, offset: 0, data: b"clone /seed /one\n".to_vec() },
            Msg::Twrite {
                tag: 9,
                fid: 2,
                offset: 123,
                data: b"clone /seed /two\nclone-commit\n".to_vec(),
            },
            read(10, 2, 0, 4096),
            attach(11, 3, b"1001"),
            walk(12, 3, 4, &[b"one"]),
            open(13, 4, r9_9p::OREAD),
            read(14, 4, 0, 64),
            stat(15, 4),
            attach(16, 5, b"1001"),
            walk(17, 5, 6, &[b"two"]),
            open(18, 6, r9_9p::OREAD),
            read(19, 6, 0, 64),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[3], Msg::Rwrite { .. }), "{replies:?}");
    assert!(matches!(replies[8], Msg::Rwrite { .. }), "{replies:?}");
    assert!(matches!(replies[9], Msg::Rwrite { .. }), "{replies:?}");
    let ctl = String::from_utf8_lossy(data(&replies[10])).to_string();
    assert!(ctl.contains("clone queued"), "{ctl}");
    assert!(ctl.contains("clones 2 ok"), "{ctl}");
    assert_eq!(data(&replies[14]), b"shared bytes");
    let one = stat_of(rstat_bytes(&replies[15]));
    assert_eq!(one.mode, 0o755);
    assert_eq!(data(&replies[19]), b"shared bytes");
    assert_eq!(handler.stats().creates, 3, "seed plus two clones");
}

#[test]
fn a_deep_control_path_is_synthesized_at_every_level() {
    let fs = Fs::format(SparseDevice::new(64 * MIB), options()).expect("formats");
    let mut handler = FossilHandler::new(fs, options(), b"/a/b/ctl".to_vec(), None);
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            open(2, 0, r9_9p::OREAD),
            read(3, 0, 0, MSIZE - 24),
            attach(4, 1, b"1001"),
            walk(5, 1, 2, &[b"a"]),
            open(6, 2, r9_9p::OREAD),
            read(7, 2, 0, MSIZE - 24),
            attach(8, 3, b"1001"),
            walk(9, 3, 4, &[b"a", b"b"]),
            open(10, 4, r9_9p::OREAD),
            read(11, 4, 0, MSIZE - 24),
            attach(12, 5, b"1001"),
            walk(13, 5, 6, &[b"a", b"b", b"ctl"]),
            open(14, 6, r9_9p::OWRITE),
            Msg::Twrite { tag: 15, fid: 6, offset: 0, data: b"stats\n".to_vec() },
            stat(16, 4),
        ],
    );
    outcome.expect("clean");
    let root_list = data(&replies[3]);
    let (first, took) = Stat::decode(root_list).unwrap();
    assert!(stat_check(&root_list[..took]));
    assert_eq!(first.name, b"a".to_vec());
    assert!(first.qid.is_dir());
    let a_list = data(&replies[7]);
    let (second, took) = Stat::decode(a_list).unwrap();
    assert!(stat_check(&a_list[..took]));
    assert_eq!(second.name, b"b".to_vec());
    let b_list = data(&replies[11]);
    let (third, took) = Stat::decode(b_list).unwrap();
    assert!(stat_check(&b_list[..took]));
    assert_eq!(third.name, b"ctl".to_vec());
    assert!(matches!(replies[14], Msg::Ropen { .. }), "{replies:?}");
    assert!(matches!(replies[15], Msg::Rwrite { .. }), "{replies:?}");
    let dir = stat_of(rstat_bytes(&replies[16]));
    assert_eq!(dir.name, b"b".to_vec());
    assert!(dir.qid.is_dir());
}

#[test]
fn wstat_and_create_are_refused_in_the_control_namespace() {
    let mut handler = fresh();
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            walk(2, 0, 1, &[b"adm"]),
            create(3, 1, b"other", 0o644, r9_9p::OREAD),
            walk(4, 0, 2, &[b"adm", b"ctl"]),
            unauth_wstat(2, b"renamed", -1),
            remove(5, 2),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[3], Msg::Rerror { .. }), "{replies:?}");
    assert!(matches!(replies[4], Msg::Rwalk { .. }), "{replies:?}");
    assert!(matches!(replies[5], Msg::Rerror { .. }), "{replies:?}");
    assert!(matches!(replies[6], Msg::Rerror { .. }), "{replies:?}");
}

#[test]
fn gc_preserves_active_rbac_enforcer() {
    let mut handler = prepared(2);
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            walk(2, 0, 1, &[b"adm", b"ctl"]),
            open(3, 1, r9_9p::OWRITE),
            Msg::Twrite { tag: 4, fid: 1, offset: 0, data: b"gc\n".to_vec() },
            clunk(5, 1),
            walk(6, 0, 2, &[b"team", b"report"]),
            open(7, 2, r9_9p::OWRITE),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[4], Msg::Rwrite { .. }), "{replies:?}");
    assert_eq!(
        replies[7],
        error(7, "permission denied"),
        "RBAC policy must remain enforced after gc"
    );
}

#[test]
fn create_refuses_shadowing_synthetic_ctl_ancestor_and_wstat_refuses_dir_truncate() {
    let mut handler = fresh();
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            create(2, 0, b"adm", 0o644, r9_9p::ORDWR),
            create(3, 0, b"mydir", r9_9p::DMDIR | 0o755, r9_9p::OREAD),
            clunk(4, 0),
            attach(5, 1, b"1001"),
            walk(6, 1, 2, &[b"mydir"]),
            unauth_wstat(2, b"", 0),
            stat(7, 2),
        ],
    );
    outcome.expect("clean");
    assert!(
        matches!(replies[2], Msg::Rerror { .. }),
        "creating /adm must be refused: {:?}",
        replies[2]
    );
    assert!(matches!(replies[3], Msg::Rcreate { .. }), "{:?}", replies[3]);
    assert!(
        matches!(replies[7], Msg::Rerror { .. }),
        "truncating a directory via wstat must be refused: {:?}",
        replies[7]
    );
    let st = stat_of(rstat_bytes(&replies[8]));
    assert!(st.qid.is_dir(), "directory must remain a directory after refused truncate");
}

#[test]
fn failed_attach_does_not_lock_connection_principal_and_federated_cannot_spoof_native() {
    use fossilsrv::handler::principal_for;
    use fossil::rbac::RbacCaller;

    assert_eq!(
        principal_for(b"federated:1001:1"),
        RbacCaller::anonymous(),
        "unverified federated names fail closed to anonymous"
    );
    assert_eq!(
        principal_for(b"federated:2147483649:notanumber"),
        RbacCaller::anonymous(),
        "malformed federated claims must fail closed to anonymous"
    );

    let mut handler = prepared(2);
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            Msg::Tattach {
                tag: 1,
                fid: 0,
                afid: NOFID,
                uname: b"1002".to_vec(),
                aname: b"/nonexistent".to_vec(),
            },
            attach(2, 1, b"1001"),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[1], Msg::Rerror { .. }));
    assert!(
        matches!(replies[2], Msg::Rattach { .. }),
        "failed attach must not lock connection principal: {:?}",
        replies[2]
    );
}

fn fresh_disk() -> TestHandler {
    let options = FsOptions::new(4096, 4 * BLOCK_SIZE);
    let fs = Fs::format_with_disk_index(
        SparseDevice::new(64 * MIB),
        SparseDevice::new(1 * MIB),
        options,
    )
    .expect("the disk-index filesystem formats");
    FossilHandler::new(fs, options, DEFAULT_CTL.to_vec(), None)
}

#[test]
fn extended_compound_scripts_walk_open_read_and_walk_stat_clunk() {
    let mut handler = fresh();
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            create(2, 0, b"hello", 0o644, r9_9p::ORDWR),
            Msg::Twrite { tag: 3, fid: 0, offset: 0, data: b"hello, fossil".to_vec() },
            clunk(4, 0),
        ],
    );
    outcome.expect("setup conversation is clean");
    assert!(matches!(replies[3], Msg::Rwrite { count: 13, .. }), "{replies:?}");

    let read_ops = compound_ops(&[
        Msg::Twalk {
            tag: 10,
            fid: 1,
            newfid: FID_CURRENT,
            wname: vec![b"hello".to_vec()],
        },
        Msg::Topen { tag: 11, fid: FID_CURRENT, mode: r9_9p::OREAD },
        Msg::Tread { tag: 12, fid: FID_CURRENT, offset: 0, count: 64 },
        Msg::Tclunk { tag: 13, fid: FID_CURRENT },
    ]);
    let stat_ops = compound_ops(&[
        Msg::Twalk {
            tag: 20,
            fid: 1,
            newfid: FID_CURRENT,
            wname: vec![b"hello".to_vec()],
        },
        Msg::Tstat { tag: 21, fid: FID_CURRENT },
        Msg::Tclunk { tag: 22, fid: FID_CURRENT },
    ]);
    let (outcome, version_reply, extended) = talk_extended(
        &mut handler,
        &[
            attach(1, 1, b"1001"),
            Msg::Tcompound { tag: 2, num_ops: 4, op_stream: read_ops },
            Msg::Tcompound { tag: 3, num_ops: 3, op_stream: stat_ops },
        ],
    );
    outcome.expect("compound conversation is clean");
    assert!(matches!(
        version_reply,
        Msg::Rversion { version, .. } if version == VERSION_EXTENDED
    ));
    assert!(matches!(extended[0].0, Msg::Rattach { .. }), "{extended:?}");
    assert_eq!(extended[0].1.qid_volatility.unwrap().class(), Some(r9_9p::VolatilityClass::Leased));

    match &extended[1].0 {
        Msg::Rcompound { num_completed, status, result_stream, .. } => {
            assert_eq!((*num_completed, *status), (4, r9_9p::COMPOUND_OK));
            let results = compound_results(result_stream);
            assert_eq!(results.len(), 4);
            assert!(matches!(results[0], Msg::Rwalk { .. }), "{results:?}");
            assert!(matches!(results[1], Msg::Ropen { .. }));
            assert!(matches!(&results[2], Msg::Rread { data, .. } if data == b"hello, fossil"));
            assert!(matches!(results[3], Msg::Rclunk { .. }));
        }
        other => panic!("expected Rcompound, got {other:?}"),
    }
    match &extended[2].0 {
        Msg::Rcompound { num_completed, status, result_stream, .. } => {
            assert_eq!((*num_completed, *status), (3, r9_9p::COMPOUND_OK));
            let results = compound_results(result_stream);
            assert_eq!(results.len(), 3);
            assert!(matches!(results[0], Msg::Rwalk { .. }), "{results:?}");
            let stat = match &results[1] {
                Msg::Rstat { stat, .. } => stat_of(stat),
                other => panic!("expected Rstat, got {other:?}"),
            };
            assert_eq!(stat.name, b"hello".to_vec());
            assert_eq!(stat.length, 13);
            assert!(matches!(results[2], Msg::Rclunk { .. }));
        }
        other => panic!("expected Rcompound, got {other:?}"),
    }
}

#[test]
fn classic_fallback_serves_plain_9p2000_and_refuses_compound() {
    let mut handler = fresh();
    let compound = compound_ops(&[Msg::Tstat { tag: 6, fid: 0 }]);
    let (outcome, replies) = talk(
        &mut handler,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            create(2, 0, b"plain", 0o644, r9_9p::ORDWR),
            Msg::Twrite { tag: 3, fid: 0, offset: 0, data: b"classic".to_vec() },
            clunk(4, 0),
            attach(5, 1, b"1001"),
            walk(6, 1, 2, &[b"plain"]),
            open(7, 2, r9_9p::OREAD),
            read(8, 2, 0, 64),
            clunk(9, 2),
            Msg::Tcompound { tag: 10, num_ops: 1, op_stream: compound },
        ],
    );
    outcome.expect("classic conversation is clean");
    assert!(matches!(
        &replies[0],
        Msg::Rversion { version, .. } if version == VERSION
    ));
    assert_eq!(data(&replies[8]), b"classic");
    assert!(matches!(replies[9], Msg::Rclunk { .. }));
    match &replies[10] {
        Msg::Rerror { ename, .. } => assert_eq!(ename, b"bad fcall type"),
        other => panic!("expected classic Rerror for Tcompound, got {other:?}"),
    }
}

#[test]
fn fossilsrv_ctl_stats_reports_disk_index_mode() {
    let mut mem = fresh();
    let (outcome, replies) = talk(
        &mut mem,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            walk(2, 0, 1, &[b"adm", b"ctl"]),
            open(3, 1, r9_9p::ORDWR),
            Msg::Twrite { tag: 4, fid: 1, offset: 0, data: b"stats\n".to_vec() },
            read(5, 1, 0, 4096),
        ],
    );
    outcome.expect("clean");
    let mem_output = String::from_utf8_lossy(data(&replies[5])).to_string();
    assert!(mem_output.contains("index=mem"), "{mem_output}");
    assert!(!mem_output.contains("index=disk"), "{mem_output}");

    let mut disk = fresh_disk();
    let (outcome, replies) = talk(
        &mut disk,
        &[
            version(NOTAG),
            attach(1, 0, b"1001"),
            create(2, 0, b"probe", 0o644, r9_9p::ORDWR),
            Msg::Twrite { tag: 3, fid: 0, offset: 0, data: b"disk-index-probe".to_vec() },
            clunk(4, 0),
            attach(5, 1, b"1001"),
            walk(6, 1, 2, &[b"probe"]),
            open(7, 2, r9_9p::OREAD),
            read(8, 2, 0, 4096),
            clunk(9, 2),
            attach(10, 3, b"1001"),
            walk(11, 3, 4, &[b"adm", b"ctl"]),
            open(12, 4, r9_9p::ORDWR),
            Msg::Twrite { tag: 13, fid: 4, offset: 0, data: b"stats\n".to_vec() },
            read(14, 4, 0, 4096),
        ],
    );
    outcome.expect("clean");
    assert_eq!(data(&replies[8]), b"disk-index-probe");
    let disk_output = String::from_utf8_lossy(data(&replies[14])).to_string();
    assert!(disk_output.contains("index=disk"), "{disk_output}");
    assert!(disk_output.contains("hits="), "{disk_output}");
    assert!(disk_output.contains("misses="), "{disk_output}");
    assert!(disk_output.contains("evictions="), "{disk_output}");
    assert!(disk_output.contains("overflow="), "{disk_output}");
    assert!(disk_output.contains("replay=0"), "{disk_output}");
    assert!(!disk_output.contains("index=mem"), "{disk_output}");
}

/// A root-walk policy for every native persona, so attach binding is tested
/// independently of each path's ACLs.
fn pair_tables() -> PolicyTables {
    let domain_hash = domain_hash();
    PolicyTables {
        domain_hash,
        anon_perm_ceiling: PermMask::WALK,
        anon_role: None,
        providers: vec![ProviderRecord {
            provider_slot: 0,
            enabled: true,
            crl_fail_closed: true,
            provider_domain_hash: domain_hash,
            group_ceiling: IdSet64::new(),
            allowed_perm_ceiling: PermMask::ALL_V1,
            default_roles: Vec::new(),
            max_crl_staleness_sec: 300,
        }],
        claims: Vec::new(),
        scopes: vec![ScopeRecord {
            scope_id: 0,
            parent_scope_id: 0,
            canon_path: "/".to_string(),
            path_hash64: scope_path_hash64(&domain_hash, "/"),
            scope_mode: ScopeMode::PosixGroupSet,
            stateless_epoch: 1,
            flags: 0,
        }],
        scope_role_rules: vec![ScopeRuleEntry {
            scope_id: 0,
            role_id: 1,
            allow: PermMask::ALL_V1,
            guard_deny: PermMask::EMPTY,
        }],
        principals: [1001u64, 1002, 1003, 1005]
            .into_iter()
            .map(|id| PrincipalRecord {
                provider_slot: 0,
                flags: 1,
                uid: uid(id),
                mapped_uid: uid(id),
                projected_groups: IdSet64::new(),
                active_roles: vec![1],
                overrides: Vec::new(),
            })
            .collect(),
        projections: Vec::new(),
        quota: r9_rbac::quota::QuotaPolicy::default(),
    }
}

const PAIR_USERS: &[u8] = b"1001:larry::\n1002:curly::\n1003:moe::\n1005:eve::\n";

fn pair_policy() -> DecodedPolicy {
    let tables = pair_tables();
    let pin = pin();
    let signature = directory::sign(&pin, DIRECTORY_SEQ, PAIR_USERS, &SEED).unwrap();
    let directories = VerifiedDirectory::verify(&signature, PAIR_USERS, &pin, DIRECTORY_SEQ).unwrap();
    let bytes = encode_signed_policy(
        &DalekEd25519,
        &SEED,
        &tables,
        &directories,
        &SigningParams {
            issuer_kid: 1,
            flags: 0,
            policy_seq: 1,
            issued_epoch: 1,
            min_valid_epoch: 1,
        },
    )
    .expect("encodes");
    decode_and_verify(&DalekEd25519, &bytes, &pin.domain.0, 1, 1, &pin, &directories)
        .expect("verifies")
}

fn authenticated_handler(uid_value: u32, groups: u64, uname: &str) -> TestHandler {
    use fossilsrv::handler::AuthenticatedPeer;
    let mut fs = Fs::format(SparseDevice::new(64 * MIB), options()).expect("formats");
    fs.mkdir(b"usr").unwrap();
    fs.attach_rbac_enforcer(RbacEnforcer::new(pair_policy()));
    let handler = FossilHandler::new(fs, options(), DEFAULT_CTL.to_vec(), None);
    let granted_groups = if groups == 0 {
        IdSet64::new()
    } else {
        IdSet64::from_sorted_unique(&[u64::from(groups)]).expect("groups")
    };
    handler.with_authenticated_peer(AuthenticatedPeer {
        uid: uid(u64::from(uid_value)),
        granted_groups,
        leaf: crypto::identity::CertificateRef {
            domain: Domain::from_name("lab.r9"),
            issuer_id: IssuerId::new([0x11; 16]).unwrap(),
            serial: Serial::new(100 + u64::from(uid_value)).unwrap(),
        },
        uname: uname.to_string(),
    })
}

#[test]
fn authenticated_peer_binds_cert_uid_and_groups_and_denies_cross_persona_attach() {
    let mut moe = authenticated_handler(1003, 0x03, "1003");
    assert_eq!(moe.authenticated_peer().expect("bound").uid, uid(1003));
    let (outcome, replies) = talk(
        &mut moe,
        &[
            version(NOTAG),
            attach(1, 0, b"native:1001"),
            attach(2, 1, b"native:1002"),
            attach(3, 2, b"native:1003"),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[1], Msg::Rerror { .. }), "Moe claiming Larry: {:?}", replies[1]);
    assert!(matches!(replies[2], Msg::Rerror { .. }), "Moe claiming Curly: {:?}", replies[2]);
    assert!(matches!(replies[3], Msg::Rattach { .. }), "Moe's own uid: {:?}", replies[3]);

    let mut eve = authenticated_handler(1005, 0x00, "1005");
    let (outcome, replies) = talk(
        &mut eve,
        &[
            version(NOTAG),
            attach(1, 0, b"native:1001"),
            attach(2, 1, b"native:1002"),
            attach(3, 2, b"native:1005"),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[1], Msg::Rerror { .. }), "Eve claiming Larry: {:?}", replies[1]);
    assert!(matches!(replies[2], Msg::Rerror { .. }), "Eve claiming Curly: {:?}", replies[2]);
    assert!(matches!(replies[3], Msg::Rattach { .. }), "Eve's own uid: {:?}", replies[3]);

    let mut larry = authenticated_handler(1001, 0x05, "1001");
    let (outcome, replies) = talk(
        &mut larry,
        &[
            version(NOTAG),
            attach(1, 0, b"native:1001"),
            attach(2, 1, b"native:1003"),
        ],
    );
    outcome.expect("clean");
    assert!(matches!(replies[1], Msg::Rattach { .. }), "{:?}", replies[1]);
    assert!(matches!(replies[2], Msg::Rerror { .. }), "Larry claiming Moe: {:?}", replies[2]);
}
