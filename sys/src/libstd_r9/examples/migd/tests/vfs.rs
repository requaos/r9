//! Host tests for the exported `/mnt/mig` 9P tree.

use std::io::{self, Read, Write};

use crypto::identity::login::{ParsedLogin, SessionId};
use crypto::identity::{
    BundledCertificate, CertificateFields, CertificateRef, Domain, IssuerId, KeyId,
    ParsedCredential, Serial, Subject, Uid,
};
use crypto::key::{DalekEd25519, Ed25519Signer};
use ds::idset64::IdSet64;
use migd::engine::{BeginRequest, MigError, MigTarget};
use migd::migration_wire::{
    MigArch, ProcSnapHeader, RECLAIM_FLAG_LIVE_SWAP, SnapFdPayload, SnapFdRecord, StatefulHandle,
    TreclaimBatchHdr, VolatilityClass,
};
use port::proc_mig::{MigSegmentsLayout, NsMountEntry, ProcSnapData, ProcSnapThread};
use migd::sim::SimTarget;
use migd::vfs::{MigFs, Node};
use r9_9p::{Fid, Handler, Msg, NOFID, ORDWR, OWRITE};

fn attach<T: MigTarget>(fs: &mut MigFs<T>) -> Fid<Node> {
    let mut fid = Fid::new(0);
    let qid = fs.attach(&mut fid, b"glenda", b"/mnt/mig").expect("attach");
    fid.qid = qid;
    fid
}

fn walk<T: MigTarget>(fs: &mut MigFs<T>, fid: &mut Fid<Node>, names: &[&[u8]]) {
    for name in names {
        let qid = fs.walk1(fid, name).expect("walk");
        fid.qid = qid;
    }
}

fn open<T: MigTarget>(fs: &mut MigFs<T>, names: &[&[u8]], mode: u8) -> Fid<Node> {
    let mut fid = attach(fs);
    walk(fs, &mut fid, names);
    let (qid, _) = fs.open(&mut fid, mode).expect("open");
    fid.qid = qid;
    fid
}

fn read_all<T: MigTarget>(fs: &mut MigFs<T>, fid: &mut Fid<Node>) -> String {
    let mut out = Vec::new();
    let mut offset = 0i64;
    loop {
        let mut buf = [0u8; 4096];
        let n = fs.read(fid, offset, &mut buf).expect("read");
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        offset += n as i64;
    }
    String::from_utf8(out).expect("UTF-8")
}

fn write_all<T: MigTarget>(fs: &mut MigFs<T>, fid: &mut Fid<Node>, data: &[u8]) {
    let n = fs.write(fid, 0, data).expect("write");
    assert_eq!(n as usize, data.len());
}

fn key_hex() -> String {
    "11".repeat(32)
}

#[test]
fn tree_answers_over_the_9p_wire() {
    let target = SimTarget::new(MigArch::X86_64, 4096);
    let mut fs = MigFs::new(target);
    let requests = vec![
        Msg::Tattach {
            tag: 1,
            fid: 0,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: b"".to_vec(),
        },
        Msg::Twalk {
            tag: 2,
            fid: 0,
            newfid: 1,
            wname: vec![b"sessions".to_vec(), b"new".to_vec()],
        },
        Msg::Topen { tag: 3, fid: 1, mode: ORDWR },
        Msg::Tread { tag: 4, fid: 1, offset: 0, count: 64 },
    ];
    let mut inbox = Vec::new();
    for request in &requests {
        inbox.extend_from_slice(&request.to_vec().expect("encode"));
    }
    let mut conn = Duplex { inbox, at: 0, outbox: Vec::new() };
    r9_9p::serve(&mut conn, &mut fs).expect("serve");
    let mut rest = conn.outbox.as_slice();
    let mut replies = Vec::new();
    while !rest.is_empty() {
        let (reply, took) = Msg::decode(rest).expect("decode");
        replies.push(reply);
        rest = &rest[took..];
    }
    assert_eq!(replies.len(), 4);
    match &replies[3] {
        Msg::Rread { data, .. } => assert_eq!(data, b"sid 1\n"),
        other => panic!("unexpected reply: {other:?}"),
    }
}

#[derive(Default)]
struct Duplex {
    inbox: Vec<u8>,
    at: usize,
    outbox: Vec<u8>,
}

impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = (self.inbox.len() - self.at).min(buf.len());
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

#[test]
fn clone_begin_stage_snapshot_commit_over_the_tree() {
    let target = SimTarget::new(MigArch::X86_64, 4096);
    let mut fs = MigFs::new(target);

    let mut new = open(&mut fs, &[b"sessions", b"new"], OWRITE);
    assert_eq!(read_all(&mut fs, &mut new), "sid 1\n");
    write_all(
        &mut fs,
        &mut new,
        format!(
            "begin arch=x86_64 pid=42 sec_flags=0x0 mm_epoch=7 ram_pages=2 key={}\n",
            key_hex()
        )
        .as_bytes(),
    );

    let mut status = open(&mut fs, &[b"sessions", b"1", b"status"], 0);
    let text = read_all(&mut fs, &mut status);
    assert!(text.contains("state=Staging"), "{text}");
    assert!(text.contains("staged_pages=0"), "{text}");

    let mut mem = open(&mut fs, &[b"sessions", b"1", b"mem"], OWRITE);
    let mut pages = vec![0u8; 2 * 4096];
    for (i, byte) in pages.iter_mut().enumerate() {
        *byte = (i & 0xff) as u8;
    }
    let n = fs.write(&mut mem, 0, &pages).expect("mem write");
    assert_eq!(n as usize, pages.len());

    let mut status = open(&mut fs, &[b"sessions", b"1", b"status"], 0);
    let status = read_all(&mut fs, &mut status);
    assert!(status.contains("staged_pages=2"), "{status}");

    let block = login_block();
    let snap_bytes = port::proc_mig::encode_proc_snap(
        &ProcSnapData {
            arch: MigArch::X86_64,
            pid: 42,
            sec_flags: 0,
            frozen: true,
            threads: vec![ProcSnapThread { slot: 0, regs: vec![1; 8], stack: Vec::new() }],
            fds: Vec::new(),
            ns_mounts: Vec::new(),
            ext: None,
        },
        &block,
    )
    .expect("canonical snapshot");
    let mut snap = open(&mut fs, &[b"sessions", b"1", b"snap"], OWRITE);
    write_all(&mut fs, &mut snap, &snap_bytes);

    let mut status = open(&mut fs, &[b"sessions", b"1", b"status"], 0);
    let status = read_all(&mut fs, &mut status);
    assert!(status.contains("state=Cutover"), "{status}");

    let mut ctl = open(&mut fs, &[b"sessions", b"1", b"ctl"], OWRITE);
    write_all(&mut fs, &mut ctl, b"commit\n");
    assert_eq!(read_all(&mut fs, &mut ctl), "committed 1000\n");

    let mut status = open(&mut fs, &[b"sessions", b"1", b"status"], 0);
    let status = read_all(&mut fs, &mut status);
    assert!(status.contains("state=Committed"), "{status}");
    assert!(status.contains("target_pid=1000"), "{status}");

    let mut root = attach(&mut fs);
    walk(&mut fs, &mut root, &[b"status"]);
    let root_status = read_all(&mut fs, &mut root);
    assert!(root_status.contains("sid=1 state=Committed"), "{root_status}");
}

#[test]
fn abort_scrubs_staged_frames_and_root_ctl_drains() {
    let target = SimTarget::new(MigArch::X86_64, 4096);
    let mut fs = MigFs::new(target);

    let mut new = open(&mut fs, &[b"sessions", b"new"], OWRITE);
    assert_eq!(read_all(&mut fs, &mut new), "sid 1\n");
    write_all(
        &mut fs,
        &mut new,
        format!("begin arch=x86_64 pid=7 sec_flags=0 mm_epoch=1 key={}\n", key_hex()).as_bytes(),
    );

    let mut mem = open(&mut fs, &[b"sessions", b"1", b"mem"], OWRITE);
    let page = [0xabu8; 4096];
    write_all(&mut fs, &mut mem, &page);

    let mut ctl = open(&mut fs, &[b"sessions", b"1", b"ctl"], OWRITE);
    write_all(&mut fs, &mut ctl, b"abort operator\n");
    assert_eq!(read_all(&mut fs, &mut ctl), "aborted\n");

    let status = read_all(&mut fs, &mut ctl);
    assert_eq!(status, "aborted\n");

    let mut status = open(&mut fs, &[b"sessions", b"1", b"status"], 0);
    let status = read_all(&mut fs, &mut status);
    assert!(status.contains("state=Aborted"), "{status}");
    let session = fs.target().session(1).expect("session");
    assert_eq!(session.pager.live_frames(), 0);
    assert_eq!(session.scrubbed_on_abort, 1);

    let mut root_ctl = open(&mut fs, &[b"ctl"], OWRITE);
    write_all(&mut fs, &mut root_ctl, b"drain\n");
    let mut root_ctl = open(&mut fs, &[b"ctl"], 0);
    assert_eq!(read_all(&mut fs, &mut root_ctl), "draining\n");

    let mut root_ctl = open(&mut fs, &[b"ctl"], OWRITE);
    write_all(&mut fs, &mut root_ctl, b"resume\n");
    let mut root_ctl = open(&mut fs, &[b"ctl"], 0);
    assert_eq!(read_all(&mut fs, &mut root_ctl), "serving\n");
}

#[test]
fn reclaim_then_commit_with_a_stateful_handle() {
    let target = SimTarget::new(MigArch::X86_64, 4096);
    let node_id = target.node_id;
    let mut fs = MigFs::new(target);
    fs.set_handoff_key([0x5a; 32]);
    let mut new = open(&mut fs, &[b"sessions", b"new"], OWRITE);
    let _ = read_all(&mut fs, &mut new);
    write_all(
        &mut fs,
        &mut new,
        format!("begin arch=x86_64 pid=9 sec_flags=0 mm_epoch=1 key={}\n", key_hex()).as_bytes(),
    );

    let handle = StatefulHandle { slot_idx: 4, r#gen: 2, shard_id: 0, flags: 0, epoch: 1 };
    let record = SnapFdRecord {
        fd: 7,
        open_mode: OWRITE,
        mount_slot: 0,
        offset: 0,
        payload: SnapFdPayload::Stateful {
            handle,
            lease_generation: 3,
            volatility: VolatilityClass::Leased,
            chan_untrusted_wire: false,
        },
    };
    let block = login_block();
    let snap_bytes = port::proc_mig::encode_proc_snap(
        &ProcSnapData {
            arch: MigArch::X86_64,
            pid: 9,
            sec_flags: 0,
            frozen: true,
            threads: vec![ProcSnapThread { slot: 0, regs: vec![1; 8], stack: Vec::new() }],
            fds: vec![record],
            ns_mounts: Vec::new(),
            ext: None,
        },
        &block,
    )
    .expect("canonical snapshot");
    let mut snap = open(&mut fs, &[b"sessions", b"1", b"snap"], OWRITE);
    write_all(&mut fs, &mut snap, &snap_bytes);

    let mut batch = TreclaimBatchHdr {
        flags: RECLAIM_FLAG_LIVE_SWAP,
        entry_count: 1,
        batch_nonce: 77,
        src_node_id: [1u8; 16],
        dst_node_id: node_id,
        handoff_proof: [0u8; 32],
    };
    batch.handoff_proof = batch.compute_handoff_proof(&[0x5a; 32]);
    let proof: String = batch.handoff_proof.iter().map(|b| format!("{b:02x}")).collect();
    let server: String = [1u8; 16].iter().map(|b| format!("{b:02x}")).collect();
    let mut ctl = open(&mut fs, &[b"sessions", b"1", b"ctl"], OWRITE);
    write_all(
        &mut fs,
        &mut ctl,
        format!("reclaim server={server} nonce=77 proof={proof}\n").as_bytes(),
    );
    assert_eq!(read_all(&mut fs, &mut ctl), "committed 1\n");
    write_all(&mut fs, &mut ctl, b"commit\n");
    assert_eq!(read_all(&mut fs, &mut ctl), "committed 1000\n");
}

#[test]
fn unknown_sessions_and_bad_commands_are_refused() {
    let target = SimTarget::new(MigArch::X86_64, 4096);
    let mut fs = MigFs::new(target);
    let mut root = attach(&mut fs);
    assert!(fs.walk1(&mut root, b"sessions").is_ok());
    assert!(fs.walk1(&mut root, b"99").is_err());
    assert!(fs.walk1(&mut root, b"bogus").is_err());

    let mut new = open(&mut fs, &[b"sessions", b"new"], OWRITE);
    let _ = read_all(&mut fs, &mut new);
    assert!(fs.write(&mut new, 0, b"begin arch=riscv64 pid=1\n").is_err(), "unknown arch refused");
    assert!(fs.write(&mut new, 0, b"wat\n").is_err(), "unknown command refused");
}

#[test]
fn commit_without_reclaim_ram_overflow_snap_oom_and_unopened_new_are_rejected() {
    let target = SimTarget::new(MigArch::X86_64, 4096);
    let mut fs = MigFs::new(target);

    // Unopened sessions/new must not execute root ctl commands like drain.
    let mut unopened = attach(&mut fs);
    walk(&mut fs, &mut unopened, &[b"sessions", b"new"]);
    assert!(fs.write(&mut unopened, 0, b"drain\n").is_err());

    // Huge ram_pages must not overflow ram_pages * PAGE_SIZE and wrap to 0 MiB.
    let mut new = open(&mut fs, &[b"sessions", b"new"], OWRITE);
    let _ = read_all(&mut fs, &mut new);
    let overflow_pages = 1u64 << 52;
    assert!(
        fs.write(
            &mut new,
            0,
            format!("begin arch=x86_64 pid=9 ram_pages={overflow_pages} key={}\n", key_hex())
                .as_bytes()
        )
        .is_err(),
        "ram_pages overflow must be rejected"
    );

    // Valid begin for session 1.
    write_all(
        &mut fs,
        &mut new,
        format!("begin arch=x86_64 pid=9 sec_flags=0 mm_epoch=1 key={}\n", key_hex()).as_bytes(),
    );

    // Malicious ns_blob_bytes = u32::MAX in a 40-byte header must fail closed without OOM.
    let mut snap = open(&mut fs, &[b"sessions", b"1", b"snap"], OWRITE);
    let oom_header = ProcSnapHeader {
        arch: MigArch::X86_64,
        proc_sec_flags: 0,
        pid: 9,
        thread_count: 1,
        fd_count: 0,
        ns_mount_count: 0,
        ureg_blob_bytes: 0,
        ns_blob_bytes: 0xFFFF_FFF8,
    };
    let mut oom_bytes = [0u8; ProcSnapHeader::LEN];
    oom_header.encode(&mut oom_bytes).unwrap();
    assert!(fs.write(&mut snap, 0, &oom_bytes).is_err(), "oversized ns_blob_bytes must fail");

    // Truncated fd_count > 0 must fail closed rather than fabricating synthetic fds.
    let trunc_header = ProcSnapHeader {
        arch: MigArch::X86_64,
        proc_sec_flags: 0,
        pid: 9,
        thread_count: 1,
        fd_count: 1,
        ns_mount_count: 0,
        ureg_blob_bytes: 0,
        ns_blob_bytes: 0,
    };
    let mut trunc_bytes = [0u8; ProcSnapHeader::LEN];
    trunc_header.encode(&mut trunc_bytes).unwrap();
    assert!(fs.write(&mut snap, 0, &trunc_bytes).is_err(), "truncated fd table must fail");

    // Snapshot with a stateful FD: skipping reclaim and jumping directly to commit MUST fail!
    let handle = StatefulHandle { slot_idx: 4, r#gen: 2, shard_id: 0, flags: 0, epoch: 1 };
    let record = SnapFdRecord {
        fd: 7,
        open_mode: OWRITE,
        mount_slot: 0,
        offset: 0,
        payload: SnapFdPayload::Stateful {
            handle,
            lease_generation: 3,
            volatility: VolatilityClass::Leased,
            chan_untrusted_wire: false,
        },
    };
    let block = login_block();
    let snap_bytes = port::proc_mig::encode_proc_snap(
        &ProcSnapData {
            arch: MigArch::X86_64,
            pid: 9,
            sec_flags: 0,
            frozen: true,
            threads: vec![ProcSnapThread { slot: 0, regs: vec![1; 8], stack: Vec::new() }],
            fds: vec![record],
            ns_mounts: Vec::new(),
            ext: None,
        },
        &block,
    )
    .expect("canonical snapshot");
    write_all(&mut fs, &mut snap, &snap_bytes);

    let mut ctl = open(&mut fs, &[b"sessions", b"1", b"ctl"], OWRITE);
    assert!(
        fs.write(&mut ctl, 0, b"commit\n").is_err(),
        "commit without Treclaim(LIVE_SWAP) on stateful FD must fail closed"
    );
}

/// A snapshot that cannot travel in one write is refused with its size and
/// the limit: one past MAX_SNAP_BYTES by long mount paths, and one whose
/// write carried only part of what its header declares.
#[test]
fn a_snapshot_too_long_for_one_write_is_refused_naming_its_size() {
    use port::migration_wire::MAX_SNAP_BYTES;
    use port::proc_mig::NsMountEntry;

    let target = SimTarget::new(MigArch::X86_64, 4096);
    let mut fs = MigFs::new(target);
    let mut new = open(&mut fs, &[b"sessions", b"new"], OWRITE);
    write_all(
        &mut fs,
        &mut new,
        format!("begin arch=x86_64 pid=9 sec_flags=0 mm_epoch=1 key={}\n", key_hex()).as_bytes(),
    );
    let block = login_block();
    let thread = ProcSnapThread { slot: 0, regs: vec![1; 8], stack: Vec::new() };
    let mut ureg = Vec::new();
    thread.encode(&mut ureg).unwrap();
    let snapshot = |count: u32, path_len: usize| {
        let mut ns_blob = Vec::new();
        for i in 0..count {
            let mut spec = format!("/srv/{i}/").into_bytes();
            spec.resize(path_len, b'x');
            NsMountEntry { mount_slot: i, flags: 0, spec: spec.clone(), mount_point: spec }
                .encode(&mut ns_blob)
                .unwrap();
        }
        let header = ProcSnapHeader {
            arch: MigArch::X86_64,
            proc_sec_flags: 0,
            pid: 9,
            thread_count: 1,
            fd_count: 0,
            ns_mount_count: count,
            ureg_blob_bytes: ureg.len() as u32,
            ns_blob_bytes: ns_blob.len() as u32,
        };
        let mut bytes = vec![0u8; ProcSnapHeader::LEN];
        header.encode_identity(&mut bytes, block.len() as u32).unwrap();
        bytes.extend_from_slice(&ureg);
        bytes.extend_from_slice(&ns_blob);
        bytes.extend_from_slice(&block);
        bytes
    };

    let mut snap = open(&mut fs, &[b"sessions", b"1", b"snap"], OWRITE);
    let long = snapshot(8192, 255);
    assert!(long.len() > MAX_SNAP_BYTES as usize);
    let err = fs.write(&mut snap, 0, &long).expect_err("an over-long snapshot is refused");
    let err = format!("{err:?}");
    assert!(err.contains(&format!("snapshot is {} bytes", long.len())), "{err}");
    assert!(err.contains(&format!("over the {MAX_SNAP_BYTES}-byte one-write limit")), "{err}");

    let split = snapshot(2000, 100);
    let err = fs.write(&mut snap, 0, &split[..8192]).expect_err("a partial write is refused");
    let err = format!("{err:?}");
    assert!(err.contains(&format!("snapshot is {} bytes but the write carried 8192", split.len())), "{err}");
    assert!(err.contains(&format!("at most {MAX_SNAP_BYTES} bytes")), "{err}");

    write_all(&mut fs, &mut snap, &snapshot(8192, 8));
}

fn login_block() -> Vec<u8> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let domain = Domain([0xab; 16]);
    let uid = Uid::new(9007199254740993).unwrap();
    let fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: IssuerId::new([4; 16]).unwrap(),
            serial: Serial::new(4294967298).unwrap(),
        },
        subject: Subject::User(uid),
        issuer_kid: KeyId::new(1).unwrap(),
        valid_from: 1,
        expires: 12,
        static_x25519_pub: [11; 32],
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[55; 32]),
    };
    let groups = IdSet64::from_sorted_unique(&[0, 63, 64, 4294967297]).unwrap();
    let leaf = BundledCertificate::sign(fields, &groups, &[33; 32]).unwrap();
    let credential = ParsedCredential::new(leaf, None).unwrap();
    let mut sid = [0u8; 16];
    sid[12..16].copy_from_slice(&n.to_le_bytes());
    let block = ParsedLogin::encode(&credential, SessionId(sid), domain, &groups).unwrap();
    port::principal::bind_migrated(100_000 + u64::from(n), &block).unwrap();
    block
}

struct RecordingTarget {
    inner: SimTarget,
    segments: Vec<(u32, Vec<u8>)>,
    raw_snapshots: Vec<(u32, Vec<u8>)>,
}

impl RecordingTarget {
    fn new(arch: MigArch, free_ram_mb: u64) -> Self {
        Self { inner: SimTarget::new(arch, free_ram_mb), segments: Vec::new(), raw_snapshots: Vec::new() }
    }
}

impl MigTarget for RecordingTarget {
    fn arch(&self) -> MigArch {
        self.inner.arch()
    }
    fn free_ram_mb(&self) -> u64 {
        self.inner.free_ram_mb()
    }
    fn node_id(&self) -> [u8; 16] {
        self.inner.node_id()
    }
    fn alloc_session(&mut self) -> u32 {
        self.inner.alloc_session()
    }
    fn begin_session(&mut self, sid: u32, req: &BeginRequest) -> Result<(), MigError> {
        self.inner.begin_session(sid, req)
    }
    fn install_key(&mut self, sid: u32, generation: u32, key: [u8; 32]) -> Result<(), MigError> {
        self.inner.install_key(sid, generation, key)
    }
    fn stage_page(
        &mut self,
        sid: u32,
        seal: migd::PageSeal<'_>,
    ) -> Result<(), MigError> {
        self.inner.stage_page(sid, seal)
    }
    fn materialize_retiring_generation(
        &mut self,
        sid: u32,
        generation: u32,
    ) -> Result<usize, MigError> {
        self.inner.materialize_retiring_generation(sid, generation)
    }
    fn install_snapshot(
        &mut self,
        sid: u32,
        snapshot: &migd::ProcSnapshot,
    ) -> Result<(), MigError> {
        self.inner.install_snapshot(sid, snapshot)
    }
    fn install_segments(&mut self, sid: u32, bytes: &[u8]) -> Result<(), MigError> {
        self.segments.push((sid, bytes.to_vec()));
        Ok(())
    }
    fn install_snapshot_raw(&mut self, sid: u32, raw: &[u8]) -> Result<(), MigError> {
        self.raw_snapshots.push((sid, raw.to_vec()));
        self.inner.install_snapshot_raw(sid, raw)
    }
    fn reclaim(
        &mut self,
        sid: u32,
        batch: &TreclaimBatchHdr,
        entries: &[migd::migration_wire::ReclaimSwapEntry],
        key: &[u8; 32],
    ) -> Result<migd::migration_wire::RreclaimBatchHdr, MigError> {
        self.inner.reclaim(sid, batch, entries, key)
    }
    fn commit(&mut self, sid: u32) -> Result<u32, MigError> {
        self.inner.commit(sid)
    }
    fn abort(&mut self, sid: u32, reason: &str) -> Result<(), MigError> {
        self.inner.abort(sid, reason)
    }
    fn session_status(&self, sid: u32) -> Option<migd::SessionStatus> {
        self.inner.session_status(sid)
    }
    fn fault_decrypt(&mut self, sid: u32, vpage: u64) -> Result<Option<[u8; 4096]>, MigError> {
        self.inner.fault_decrypt(sid, vpage)
    }
}

#[test]
fn segments_and_canonical_raw_snapshot_are_forwarded_verbatim() {
    use port::migration_wire::{DirtySegmentDesc, SEG_FLAG_EXEC, SEG_FLAG_READ};
    use port::proc_mig::encode_proc_snap;

    let target = RecordingTarget::new(MigArch::X86_64, 4096);
    let mut fs = MigFs::new(target);
    let mut new = open(&mut fs, &[b"sessions", b"new"], OWRITE);
    assert_eq!(read_all(&mut fs, &mut new), "sid 1\n");
    write_all(
        &mut fs,
        &mut new,
        format!(
            "begin arch=x86_64 pid=42 sec_flags=0x0 mm_epoch=7 ram_pages=2 key={}\n",
            key_hex()
        )
        .as_bytes(),
    );

    let layout = MigSegmentsLayout {
        segments: vec![DirtySegmentDesc {
            base_page: 0,
            page_count: 2,
            seg_flags: SEG_FLAG_READ | SEG_FLAG_EXEC,
            volatility: VolatilityClass::Immutable,
            backing_score: [0u8; 32],
        }],
        heap: (2 << 12, 3 << 12),
        stack: (3 << 12, 4 << 12),
        tos: (3 << 12, 4 << 12),
        entry: 0x1000,
    };
    let layout_bytes = layout.to_bytes().expect("segments bytes");
    let mut segments = open(&mut fs, &[b"sessions", b"1", b"segments"], OWRITE);
    write_all(&mut fs, &mut segments, &layout_bytes);
    assert_eq!(fs.target().segments, vec![(1, layout_bytes.clone())]);

    let snapshot_data = ProcSnapData {
        arch: MigArch::X86_64,
        pid: 42,
        sec_flags: 0,
        frozen: true,
        threads: vec![ProcSnapThread { slot: 0, regs: vec![0x11; 64], stack: vec![0x22; 16] }],
        fds: Vec::new(),
        ns_mounts: vec![NsMountEntry {
            mount_slot: 1,
            flags: 0,
            spec: b"/n/local".to_vec(),
            mount_point: b"/n".to_vec(),
        }],
        ext: None,
    };
    let block = login_block();
    let raw = encode_proc_snap(&snapshot_data, &block).unwrap();
    let mut snap = open(&mut fs, &[b"sessions", b"1", b"snap"], OWRITE);
    write_all(&mut fs, &mut snap, &raw);
    assert_eq!(fs.target().raw_snapshots, vec![(1, raw)]);

    let mut status_fid = open(&mut fs, &[b"sessions", b"1", b"status"], 0);
    let status = read_all(&mut fs, &mut status_fid);
    assert!(status.contains("state=Cutover"), "{status}");
    let session = fs.target().inner.session(1).expect("session");
    let stored = session.snapshot.as_ref().expect("snapshot");
    assert_eq!(stored.threads[0].ureg, vec![0x11; 64]);
    assert_eq!(stored.threads[0].fpu, vec![0x22; 16]);

    let mut segments = open(&mut fs, &[b"sessions", b"1", b"segments"], 0);
    assert!(fs.read(&mut segments, 0, &mut [0u8; 8]).is_err(), "segments is write-only");
}
