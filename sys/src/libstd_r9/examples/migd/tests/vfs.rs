//! Host tests for the exported `/mnt/mig` 9P tree.

use std::io::{self, Read, Write};

use migd::migration_wire::{
    MigArch, ProcSnapHeader, RECLAIM_FLAG_LIVE_SWAP, SnapFdPayload, SnapFdRecord, StatefulHandle,
    TreclaimBatchHdr, VolatilityClass,
};
use migd::sim::SimTarget;
use migd::vfs::{MigFs, Node};
use r9_9p::{Fid, Handler, Msg, NOFID, ORDWR, OWRITE};

fn attach(fs: &mut MigFs<SimTarget>) -> Fid<Node> {
    let mut fid = Fid::new(0);
    let qid = fs.attach(&mut fid, b"glenda", b"/mnt/mig").expect("attach");
    fid.qid = qid;
    fid
}

fn walk(fs: &mut MigFs<SimTarget>, fid: &mut Fid<Node>, names: &[&[u8]]) {
    for name in names {
        let qid = fs.walk1(fid, name).expect("walk");
        fid.qid = qid;
    }
}

fn open(fs: &mut MigFs<SimTarget>, names: &[&[u8]], mode: u8) -> Fid<Node> {
    let mut fid = attach(fs);
    walk(fs, &mut fid, names);
    let (qid, _) = fs.open(&mut fid, mode).expect("open");
    fid.qid = qid;
    fid
}

fn read_all(fs: &mut MigFs<SimTarget>, fid: &mut Fid<Node>) -> String {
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

fn write_all(fs: &mut MigFs<SimTarget>, fid: &mut Fid<Node>, data: &[u8]) {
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

    let header = ProcSnapHeader {
        arch: MigArch::X86_64,
        proc_sec_flags: 0,
        pid: 42,
        thread_count: 1,
        fd_count: 0,
        ns_mount_count: 0,
        ureg_blob_bytes: 0,
        ns_blob_bytes: 0,
    };
    let mut snap_bytes = [0u8; ProcSnapHeader::LEN];
    header.encode(&mut snap_bytes).expect("snap header");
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
    let header = ProcSnapHeader {
        arch: MigArch::X86_64,
        proc_sec_flags: 0,
        pid: 9,
        thread_count: 1,
        fd_count: 1,
        ns_mount_count: 0,
        ureg_blob_bytes: 0,
        ns_blob_bytes: 0,
    };
    let mut snap_bytes = vec![0u8; ProcSnapHeader::LEN + SnapFdRecord::LEN];
    header.encode(&mut snap_bytes[..ProcSnapHeader::LEN]).unwrap();
    record.encode(&mut snap_bytes[ProcSnapHeader::LEN..]).unwrap();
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
    let mut snap_bytes = vec![0u8; ProcSnapHeader::LEN + SnapFdRecord::LEN];
    trunc_header.encode(&mut snap_bytes[..ProcSnapHeader::LEN]).unwrap();
    record.encode(&mut snap_bytes[ProcSnapHeader::LEN..]).unwrap();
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
            ureg_blob_bytes: 0,
            ns_blob_bytes: ns_blob.len() as u32,
        };
        let mut bytes = vec![0u8; ProcSnapHeader::LEN];
        header.encode(&mut bytes).unwrap();
        bytes.extend_from_slice(&ns_blob);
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
