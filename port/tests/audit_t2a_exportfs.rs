//! Audit T2A tests for `port::exportfs` and `port::chan::msg`:
//! 1. `ExportSession` lease mode classification (`ORDWR`, `OREAD | OTRUNC`, `OEXEC`).
//! 2. `ExportSession` state rollback on `Topen` lease conflict and cleanup on failed `Tremove`.
//! 3. `SimpleVfs` `offset + len` arithmetic overflow / unbounded resize protection.
//! 4. `chan::msg::decode_body(TSTREAM)` unpadded small-body (`data.len() == count`) decoding.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crypto::identity::{IssuerId, Uid};
use crypto::key::Key;
use ds::idset64::IdSet64;
use port::chan::NOTAG;
use port::chan::msg::{self, Msg};
use port::chan::tlv::Exts;
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::dat::{OEXEC, OREAD, ORDWR, OTRUNC, Qid};
use port::devmnt::{ClientBootstrapDriver, FactotumRpcChan, MntAuthError};
use port::exportfs::{
    DialectDecision, ExportSession, ExportVfs, ServerBootstrapDriver, SimpleVfs,
};
use port::lease::{LeaseBroker, LeaseControl, LeaseError, LeaseWait};
use port::mcslock::Lock;
use port::quota_enforcer::PrincipalMeterTable;
use r9_rbac::wire::scope_path_hash64;
use r9_rbac::{
    DecodedPolicy, DecodedRbacHeader, DirectoryLabels, PermMask, PrincipalRecord, ProviderRecord,
    QuotaPolicy, ScopeMode, ScopeRecord, ScopeRuleEntry,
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
    msg::encode_body(message, &mut out).expect("encode_body");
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

fn new_session() -> (ExportSession, Session) {
    let mut server = ServerBootstrapDriver::new(9, TransportConfig::default());
    let mut factotum = MockFactotum;
    let mut client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());

    let tversion = frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion { msize: 8192, version: port::chan::VERSION_AEAD.to_vec(), feature_mask: None }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) = server.on_plain_frame(&tversion, &mut factotum).unwrap();
    assert!(matches!(decision, Some(DialectDecision::NativeAead { .. })));
    client.absorb(&rversion);

    let tauth = frame(
        wire::TAUTH,
        1,
        &body(&Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
    );
    client.absorb(&tauth);
    let (rauth, _, _) = server.on_plain_frame(&tauth, &mut factotum).unwrap();
    client.absorb(&rauth);

    let twrite = frame(
        wire::TWRITE,
        2,
        &body(&Msg::Twrite { fid: 7, offset: 0, data: b"client exchange bytes".to_vec() }),
    );
    client.absorb(&twrite);
    let (rwrite, _, _) = server.on_plain_frame(&twrite, &mut factotum).unwrap();
    client.absorb(&rwrite);

    let tread = frame(wire::TREAD, 3, &body(&Msg::Tread { fid: 7, offset: 0, count: 512 }));
    client.absorb(&tread);
    let (rread, session, _) = server.on_plain_frame(&tread, &mut factotum).unwrap();
    client.absorb(&rread);
    let session = *session.unwrap();
    let secret = factotum.session_secret().unwrap();
    (session, client.finish(secret))
}

fn rpc(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    typ: u8,
    tag: u16,
    message: &Msg,
) -> Msg {
    let mut packet = client.seal(typ, tag, [0u8; 8], &Exts::default(), &body(message), 0).unwrap();
    let mut factotum = MockFactotum;
    let replies = server.handle_packet(&mut packet, vfs, 0, &mut factotum).unwrap();
    let mut reply = replies.into_iter().next().unwrap();
    let verified = client.open(Unverified::new(&mut reply, 8192).unwrap(), 0).unwrap();
    msg::decode_body(verified.header().typ, verified.body()).unwrap()
}

#[derive(Default)]
struct TrackingLease {
    reads: AtomicUsize,
    writes: AtomicUsize,
    releases: AtomicUsize,
    fail_reads: AtomicBool,
}

impl LeaseBroker for TrackingLease {
    fn acquire_read(&self, _qid: u64, _client: u32, _now: u64) -> Result<u64, LeaseError> {
        if self.fail_reads.load(Ordering::SeqCst) {
            return Err(LeaseError::Conflict);
        }
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(1)
    }
    fn request_write(
        &self,
        qid: u64,
        writer: u32,
        now: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(Some(LeaseWait {
            qid_path: qid,
            writer,
            lease_gen: 2,
            deadline_ms: now.saturating_add(1_000),
        }))
    }
    fn wait(&self, wait: &LeaseWait, _now: &dyn Fn() -> u64) -> Result<u64, LeaseError> {
        Ok(wait.lease_gen)
    }
    fn on_revoke_ack(&self, _qid: u64, _client: u32) -> Result<bool, LeaseError> {
        Ok(true)
    }
    fn release(&self, _qid: u64, _client: u32) -> Result<(), LeaseError> {
        self.releases.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn is_client_fenced(&self, _client: u32) -> bool {
        false
    }
    fn register(&self, _client: u32, _control: Arc<dyn LeaseControl>) {}
    fn deregister(&self, _client: u32) {}
}

struct DenyRemoveVfs {
    inner: SimpleVfs,
}

impl ExportVfs for DenyRemoveVfs {
    fn root_qid(&self) -> Qid {
        self.inner.root_qid()
    }
    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        self.inner.walk(from, name)
    }
    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.inner.read(qid, offset, count)
    }
    fn write(
        &mut self,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        self.inner.write(qid, offset, data)
    }
    fn remove(&mut self, _qid: &Qid) -> core::result::Result<(), &'static str> {
        Err("remove refused")
    }
    fn clunk(&mut self, qid: &Qid) {
        self.inner.clunk(qid)
    }
}

fn full_policy() -> DecodedPolicy {
    let allow = PermMask::WALK
        .union(PermMask::READ)
        .union(PermMask::WRITE)
        .union(PermMask::CREATE)
        .union(PermMask::REMOVE)
        .union(PermMask::STREAM)
        .union(PermMask::LEASE_READ)
        .union(PermMask::LEASE_WRITE);
    let domain_hash = [0u8; 16];
    let quota = QuotaPolicy::default();
    DecodedPolicy {
        header: DecodedRbacHeader {
            issuer_kid: 1,
            flags: 0,
            policy_seq: 1,
            issued_epoch: 1,
            min_valid_epoch: 0,
            anon_perm_ceiling: PermMask::EMPTY,
            anon_flags: 0,
            anon_role_id: None,
            domain_hash,
            provider_count: 1,
            claim_count: 0,
            scope_count: 1,
            rule_count: 1,
            principal_count: 1,
            projection_count: 0,
            quota_profile_count: quota.profiles.len() as u32,
            quota_binding_count: quota.bindings.len() as u32,
            arena_byte_len: 0,
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            body_blake3: [0u8; 32],
            ed25519_sig: [0u8; 64],
        },
        providers: vec![ProviderRecord {
            provider_slot: 0,
            enabled: true,
            crl_fail_closed: true,
            provider_domain_hash: domain_hash,
            group_ceiling: IdSet64::new(),
            allowed_perm_ceiling: PermMask::ALL_V1,
            default_roles: Vec::new(),
            max_crl_staleness_sec: 0,
        }],
        claims: Vec::new(),
        scopes: vec![ScopeRecord {
            scope_id: 0,
            parent_scope_id: 0,
            canon_path: "/".to_string(),
            path_hash64: scope_path_hash64(&domain_hash, "/"),
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 1,
            flags: 0,
        }],
        scope_role_rules: vec![ScopeRuleEntry {
            scope_id: 0,
            role_id: 1,
            allow,
            guard_deny: PermMask::EMPTY,
        }],
        principals: vec![PrincipalRecord {
            provider_slot: 0,
            flags: 1,
            uid: Uid::new(100).unwrap(),
            mapped_uid: Uid::new(100).unwrap(),
            projected_groups: IdSet64::new(),
            active_roles: vec![1],
            overrides: Vec::new(),
        }],
        projections: Vec::new(),
        quota,
        directory: DirectoryLabels {
            sequence: 1,
            digest: [0u8; 32],
            user_labels: Vec::new(),
            group_labels: Vec::new(),
            block_len: 56,
        },
    }
}

#[test]
fn exportfs_lease_modes_distinguish_ordwr_otrunc_and_oexec() {
    let (mut server, mut client) = new_session();
    let lease = Arc::new(TrackingLease::default());
    server.set_lease(lease.clone(), 42, || 0);

    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"rw", b"hello");
    vfs.add_file(b"trunc", b"hello");
    vfs.add_file(b"exec", b"hello");

    let r = rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TATTACH,
        1,
        &Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() },
    );
    assert!(matches!(r, Msg::Rattach { .. }));

    // 1. ORDWR (2) must acquire an EXCLUSIVE WRITE lease, not a shared read lease!
    rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWALK,
        2,
        &Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"rw".to_vec()] },
    );
    let ropen = rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TOPEN,
        3,
        &Msg::Topen { fid: 2, mode: ORDWR as u8 },
    );
    assert!(matches!(ropen, Msg::Ropen { .. }));
    assert_eq!(lease.writes.load(Ordering::SeqCst), 1, "ORDWR must request a write lease");
    assert_eq!(lease.reads.load(Ordering::SeqCst), 0, "ORDWR must not take a read-only lease");

    // 2. OREAD | OTRUNC (0x10) mutates the file and must acquire an EXCLUSIVE WRITE lease!
    rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWALK,
        4,
        &Msg::Twalk { fid: 1, newfid: 3, wname: vec![b"trunc".to_vec()] },
    );
    let ropen2 = rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TOPEN,
        5,
        &Msg::Topen { fid: 3, mode: (OREAD | OTRUNC) as u8 },
    );
    assert!(matches!(ropen2, Msg::Ropen { .. }));
    assert_eq!(
        lease.writes.load(Ordering::SeqCst),
        2,
        "OREAD|OTRUNC must request a write lease"
    );

    // 3. OEXEC (3) is read/execute only and must acquire a SHARED READ lease, not write!
    rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWALK,
        6,
        &Msg::Twalk { fid: 1, newfid: 4, wname: vec![b"exec".to_vec()] },
    );
    let ropen3 = rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TOPEN,
        7,
        &Msg::Topen { fid: 4, mode: OEXEC as u8 },
    );
    assert!(matches!(ropen3, Msg::Ropen { .. }));
    assert_eq!(lease.writes.load(Ordering::SeqCst), 2, "OEXEC must not request a write lease");
    assert_eq!(lease.reads.load(Ordering::SeqCst), 1, "OEXEC must acquire a shared read lease");
}

#[test]
fn exportfs_failed_open_and_failed_remove_clean_up_fid_and_lease_state() {
    let (mut server, mut client) = new_session();
    let lease = Arc::new(TrackingLease::default());
    server.set_lease(lease.clone(), 42, || 0);
    server
        .set_verified_identity(port::quota_enforcer::VerifiedIdentity::domain_member(
            0,
            Uid::new(100).unwrap(),
            Uid::new(100).unwrap(),
            1,
        ))
        .unwrap();
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    server.set_rbac_policy(Arc::new(Lock::new("rbac-test", full_policy())));

    let mut inner = SimpleVfs::new();
    inner.add_file(b"f1", b"abc");
    inner.add_file(b"pinned", b"xyz");
    let mut vfs = DenyRemoveVfs { inner };

    rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TATTACH,
        1,
        &Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() },
    );

    // Part A: Failed Topen(OREAD) due to lease conflict must NOT mark fid as opened(READ).
    rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWALK,
        2,
        &Msg::Twalk { fid: 1, newfid: 10, wname: vec![b"f1".to_vec()] },
    );
    lease.fail_reads.store(true, Ordering::SeqCst);
    let r = rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TOPEN,
        3,
        &Msg::Topen { fid: 10, mode: OREAD as u8 },
    );
    assert!(matches!(r, Msg::Rerror { ref ename } if ename == b"lease conflict"), "got {r:?}");
    lease.fail_reads.store(false, Ordering::SeqCst);

    // Since Topen(OREAD) failed, fid 10 is still unopened; Twrite must NOT be
    // rejected by stale `open_req_perms = READ` from the failed Topen!
    let rw = rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWRITE,
        4,
        &Msg::Twrite { fid: 10, offset: 0, data: b"Z".to_vec() },
    );
    assert!(
        matches!(rw, Msg::Rwrite { count: 1 }),
        "failed Topen must not leave fid marked opened(READ), got {rw:?}"
    );

    // Part B: Failed Tremove (9P clunks fid even when remove fails!) must still
    // release the fid's lease and retire fid_meta (bumping handle generation).
    rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWALK,
        5,
        &Msg::Twalk { fid: 1, newfid: 20, wname: vec![b"pinned".to_vec()] },
    );
    let h_before = server.fid_handle(20).expect("fid 20 handle before remove");
    let ro = rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TOPEN,
        6,
        &Msg::Topen { fid: 20, mode: OREAD as u8 },
    );
    assert!(matches!(ro, Msg::Ropen { .. }));

    let rem = rpc(&mut client, &mut server, &mut vfs, wire::TREMOVE, 7, &Msg::Tremove { fid: 20 });
    assert!(matches!(rem, Msg::Rerror { ref ename } if ename == b"remove refused"));

    assert!(
        server.fid_handle(20).is_none(),
        "failed Tremove clunks the fid and must retire fid_meta"
    );
    assert_eq!(
        lease.releases.load(Ordering::SeqCst),
        1,
        "failed Tremove must still release the clunked fid's lease"
    );

    // Reusing fid 20 in a new Twalk must observe a bumped handle generation.
    rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWALK,
        8,
        &Msg::Twalk { fid: 1, newfid: 20, wname: vec![b"pinned".to_vec()] },
    );
    let h_after = server.fid_handle(20).expect("fid 20 handle after re-walk");
    assert_eq!(h_after.r#gen, h_before.r#gen + 1, "retired fid slot must bump generation");
}

#[test]
fn simple_vfs_write_rejects_overflow_and_huge_offsets() {
    let mut vfs = SimpleVfs::new();
    let qid = vfs.add_file(b"f", b"seed");

    assert!(
        vfs.write(&qid, u64::MAX, b"abc").is_err(),
        "u64::MAX offset + data.len() must return Err, not panic on usize overflow"
    );
    assert!(
        vfs.write(&qid, 1u64 << 40, b"abc").is_err(),
        "1 TiB offset in SimpleVfs must return Err, not OOM-abort"
    );
    assert_eq!(vfs.read(&qid, 0, u32::MAX).unwrap(), b"seed");
    assert_eq!(vfs.read(&qid, 2, u32::MAX).unwrap(), b"ed");
}

#[test]
fn chan_msg_tstream_decodes_unpadded_small_body_form() {
    let handle = [1, 2, 3, 4, 5, 6, 7, 8];
    let payload = b"hello";
    let mut raw = Vec::new();
    raw.extend_from_slice(&handle);
    raw.extend_from_slice(&9u32.to_le_bytes()); // stream_id
    raw.extend_from_slice(&64u64.to_le_bytes()); // offset
    raw.extend_from_slice(&(payload.len() as u32).to_le_bytes()); // count
    raw.extend_from_slice(&1u16.to_le_bytes()); // flags
    raw.extend_from_slice(&0u16.to_le_bytes()); // reserved
    raw.extend_from_slice(payload); // unpadded volatile/small-body tail (len == count)

    let decoded = msg::decode_body(wire::TSTREAM, &raw)
        .expect("unpadded Tstream where data.len() == count must decode");
    assert_eq!(
        decoded,
        Msg::Tstream {
            fid_handle: handle,
            stream_id: 9,
            offset: 64,
            count: 5,
            flags: 1,
            data: payload.to_vec(),
        }
    );
}
