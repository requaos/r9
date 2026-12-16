//! Phase M.3 host pins for the portable `#p` migration core.
//!
//! One scripted mock implements `ProcMigHooks`: it parks the `RFMEM` group,
//! clears pending dirty pages and counts the synchronous TLB shootdown it
//! would have run on every clear.  The whole `/proc/<pid>/{ctl,dirty,snap}`
//! surface is driven through `devproc`, then decoded with the Phase M.2
//! `migration_wire` records.  The pure encoder tests pin the Roaring
//! Array→Bitmap promotion, the 256 MiB high-key split, Venti-only segments
//! and every fail-closed refusal.

use std::collections::BTreeMap;
use std::sync::Mutex;

use port::dat::{OREAD, OWRITE};
use port::devproc;
use port::fid::{StatefulHandle, StatelessCap, VolatilityClass};
use port::migration_wire::{
    DIRTY_FLAG_CLEARED_ON_READ, DIRTY_FLAG_FROZEN_FINAL, DIRTY_FLAG_HAS_SHARED_SEG, DirtyDomain,
    DirtyMapHeader, DirtySegmentDesc, FD_KIND_LOCAL_DEV, FD_KIND_STATEFUL, FD_KIND_STATELESS,
    MigArch, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, PROC_SEC_RFCKEY, PROC_SEC_RFNOLEGACY,
    ProcSnapHeader, RoaringContainerHdr, RoaringContainerKind, SEG_FLAG_EXEC, SEG_FLAG_READ,
    SEG_FLAG_SHARED, SEG_FLAG_VENTI_BACKED, SEG_FLAG_WRITE, SnapFdPayload, SnapFdRecord,
    validate_dirty_segment_set,
};
use port::proc_mig::{
    MIG_NOT_SUPPORTED, NON_MIGRATABLE, NsMountEntry, ProcDirtyData, ProcMigHooks, ProcSnapData,
    ProcSnapThread, SNAP_NOT_FROZEN, encode_proc_dirty, encode_proc_snap,
};

const PID: u64 = 7;
const PID_PRIVATE: u64 = 8;
const PID_NOSWAP: u64 = 9;

// ---------------------------------------------------------------------------
// The scripted arch-side migration hooks
// ---------------------------------------------------------------------------

struct MockProc {
    frozen: bool,
    dirtylog: bool,
    sec_flags: u32,
    dirty: Vec<u64>,
    segments: Vec<DirtySegmentDesc>,
    generation: u32,
    mm_epoch: u64,
    shootdowns: u32,
}

struct MockState {
    procs: BTreeMap<u64, MockProc>,
}

struct MockHooks {
    state: Mutex<MockState>,
}

static MOCK: MockHooks = MockHooks { state: Mutex::new(MockState { procs: BTreeMap::new() }) };

impl ProcMigHooks for MockHooks {
    fn set_dirty_tracking(&self, pid: u64, enabled: bool) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        let p = st.procs.get_mut(&pid).ok_or("mock: no such process")?;
        p.dirtylog = enabled;
        Ok(())
    }

    fn freeze_group(&self, pid: u64) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        let p = st.procs.get_mut(&pid).ok_or("mock: no such process")?;
        p.frozen = true;
        Ok(())
    }

    fn thaw_group(&self, pid: u64) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        let p = st.procs.get_mut(&pid).ok_or("mock: no such process")?;
        p.frozen = false;
        Ok(())
    }

    fn harvest_dirty_mm(&self, pid: u64, clear: bool) -> port::Result<ProcDirtyData> {
        let mut st = self.state.lock().unwrap();
        let p = st.procs.get_mut(&pid).ok_or("mock: no such process")?;
        // The arch contract: refuse before touching page tables, so a
        // factotum read must not even reach the shootdown.
        if (p.sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP)) != 0 {
            return Err(NON_MIGRATABLE);
        }
        if clear {
            p.shootdowns += 1;
        }
        let dirty = if clear { std::mem::take(&mut p.dirty) } else { p.dirty.clone() };
        p.generation += 1;
        Ok(ProcDirtyData {
            arch: MigArch::X86_64,
            frozen: p.frozen,
            cleared: clear,
            generation: p.generation,
            mm_epoch: p.mm_epoch,
            proc_sec_flags: p.sec_flags,
            segments: p.segments.clone(),
            dirty_vpages: dirty,
        })
    }

    fn capture_proc_snap(&self, pid: u64) -> port::Result<ProcSnapData> {
        let st = self.state.lock().unwrap();
        let p = st.procs.get(&pid).ok_or("mock: no such process")?;
        if (p.sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP)) != 0 {
            return Err(NON_MIGRATABLE);
        }
        Ok(ProcSnapData {
            arch: MigArch::X86_64,
            pid: pid as u32,
            sec_flags: p.sec_flags,
            frozen: p.frozen,
            threads: vec![
                ProcSnapThread { slot: 0, regs: vec![0x11; 64], stack: vec![0x22; 16] },
                ProcSnapThread { slot: 1, regs: vec![0x33; 32], stack: Vec::new() },
            ],
            fds: vec![snap_fd_stateful(), snap_fd_stateless(), snap_fd_local()],
            ns_mounts: vec![NsMountEntry {
                mount_slot: 1,
                flags: 0,
                spec: b"/n/local".to_vec(),
                mount_point: b"/n".to_vec(),
            }],
        })
    }
}

fn snap_fd_stateful() -> SnapFdRecord {
    SnapFdRecord {
        fd: 3,
        open_mode: 2,
        mount_slot: 1,
        offset: 0x2000,
        payload: SnapFdPayload::Stateful {
            handle: StatefulHandle { slot_idx: 4, r#gen: 9, shard_id: 2, flags: 0, epoch: 7 },
            lease_generation: 11,
            volatility: VolatilityClass::Leased,
            chan_untrusted_wire: false,
        },
    }
}

fn snap_fd_stateless() -> SnapFdRecord {
    SnapFdRecord {
        fd: 4,
        open_mode: 1,
        mount_slot: 1,
        offset: 0,
        payload: SnapFdPayload::Stateless {
            cap: StatelessCap {
                qid_path: 0x1234,
                qid_vers: 2,
                qid_type: 0,
                mode: 1,
                epoch: 5,
                authority_id: 0xAA,
                mac_tag: [0x5A; 16],
            },
        },
    }
}

fn snap_fd_local() -> SnapFdRecord {
    SnapFdRecord {
        fd: 5,
        open_mode: 0,
        mount_slot: 0,
        offset: 0,
        payload: SnapFdPayload::LocalSynthetic { dev_letter: b'c', sub_kind: 1 },
    }
}

fn text_segment() -> DirtySegmentDesc {
    DirtySegmentDesc {
        base_page: 0x1000,
        page_count: 0x100,
        seg_flags: SEG_FLAG_READ | SEG_FLAG_EXEC | SEG_FLAG_VENTI_BACKED,
        volatility: VolatilityClass::Immutable,
        backing_score: [0x5A; 32],
    }
}

fn heap_segment() -> DirtySegmentDesc {
    DirtySegmentDesc {
        base_page: 0x2000,
        page_count: 0x40,
        seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE,
        volatility: VolatilityClass::Volatile,
        backing_score: [0; 32],
    }
}

fn seed_proc(pid: u64, sec_flags: u32, dirty: Vec<u64>) {
    let mut st = MOCK.state.lock().unwrap();
    st.procs.insert(
        pid,
        MockProc {
            frozen: false,
            dirtylog: false,
            sec_flags,
            dirty,
            segments: vec![text_segment(), heap_segment()],
            generation: 0,
            mm_epoch: 0x99,
            shootdowns: 0,
        },
    );
}

fn mock_proc(pid: u64) -> (bool, bool, u32) {
    let st = MOCK.state.lock().unwrap();
    let p = st.procs.get(&pid).unwrap();
    (p.frozen, p.dirtylog, p.shootdowns)
}

// ---------------------------------------------------------------------------
// /proc plumbing helpers
// ---------------------------------------------------------------------------

fn open_pid_file(pid: u64, name: &[u8], mode: u32) -> port::dat::Chan {
    let root = devproc::attach();
    let dir = devproc::walk(&root, pid.to_string().as_bytes()).expect("walk pid");
    let file = devproc::walk(&dir, name).expect("walk per-pid file");
    devproc::open(&file, mode).expect("open per-pid file")
}

fn read_snapshot(c: &mut port::dat::Chan) -> port::Result<Vec<u8>> {
    let mut buf = [0u8; 65536];
    let n = devproc::read(c, &mut buf, 0)? as usize;
    assert!(n < buf.len(), "the test buffer holds a whole snapshot");
    Ok(buf[..n].to_vec())
}

/// Parse a directory read's stat(5) records into (name, qid path, mode).
fn parse_dir(buf: &[u8]) -> Vec<(String, u64, u32)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 2 <= buf.len() {
        let sz = u16::from_le_bytes([buf[i], buf[i + 1]]) as usize;
        if sz == 0 {
            break;
        }
        let rec = &buf[i..i + 2 + sz];
        let qid_path = u64::from_le_bytes(rec[13..21].try_into().unwrap());
        let mode = u32::from_le_bytes(rec[21..25].try_into().unwrap());
        let mut p = 41usize;
        let mut names = Vec::new();
        for _ in 0..4 {
            let nlen = u16::from_le_bytes([rec[p], rec[p + 1]]) as usize;
            p += 2;
            names.push(String::from_utf8(rec[p..p + nlen].to_vec()).unwrap());
            p += nlen;
        }
        assert_eq!(p, 2 + sz, "the record ends exactly after FOUR strings");
        out.push((names[0].clone(), qid_path, mode));
        i += 2 + sz;
    }
    out
}

fn pid_listing(pid: u64) -> Vec<(String, u64, u32)> {
    let root = devproc::attach();
    let dir = devproc::walk(&root, pid.to_string().as_bytes()).expect("walk pid");
    let mut dir = devproc::open(&dir, OREAD).expect("open pid dir");
    let mut buf = [0u8; 8192];
    let n = devproc::read(&mut dir, &mut buf, u64::MAX).expect("read pid dir");
    parse_dir(&buf[..n as usize])
}

fn ctl_write(pid: u64, text: &[u8]) -> port::Result<u64> {
    let mut c = open_pid_file(pid, b"ctl", OWRITE);
    devproc::write(&mut c, text)
}

// The pid directory listing asks the proc hooks for status/args lengths;
// this binary's fake table is the three migration pids.
fn hook_list() -> Vec<u64> {
    vec![PID, PID_PRIVATE, PID_NOSWAP]
}

fn hook_info(pid: u64, lend: &mut dyn FnMut(devproc::ProcInfo<'_>)) -> bool {
    if ![PID, PID_PRIVATE, PID_NOSWAP].contains(&pid) {
        return false;
    }
    lend(devproc::ProcInfo { name: b"mig", user: b"glenda", state: "Running", args: b"mig\0", pri: 0 });
    true
}

fn hook_noop(_: u64) -> port::Result<()> {
    Ok(())
}

fn hook_pri(_: u64, _: u32) -> port::Result<()> {
    Ok(())
}

// ---------------------------------------------------------------------------
// 1. The full #p surface: ctl verbs, dirty stream, ordered freeze + snap
// ---------------------------------------------------------------------------

#[test]
fn proc_mig_ctl_dirty_snap_surface() {
    devproc::set_proc_hooks(devproc::ProcHooks {
        list: hook_list,
        info: hook_info,
        set_pri: hook_pri,
        set_private: hook_noop,
        waitstop: hook_noop,
        kill: hook_noop,
        ns: |_, _| false,
    });
    seed_proc(PID, PROC_SEC_RFCKEY, vec![0x2000, 0x2007, 0x203F]);
    seed_proc(PID_PRIVATE, PROC_SEC_PRIVATE, vec![0x2001]);
    seed_proc(PID_NOSWAP, PROC_SEC_NOSWAP, vec![0x2002]);

    // -- Before the arch backend registers, the migration files are absent
    //    from the listing, walkable by name, and read cleanly as unsupported.
    let names: Vec<String> = pid_listing(PID).into_iter().map(|e| e.0).collect();
    assert_eq!(
        names,
        ["args", "ctl", "note", "notepg", "ns", "status"],
        "no migration files without hooks"
    );
    let mut unsupported = open_pid_file(PID, b"dirty", OREAD);
    assert_eq!(read_snapshot(&mut unsupported), Err(MIG_NOT_SUPPORTED));
    let mut unsupported = open_pid_file(PID, b"snap", OREAD);
    assert_eq!(read_snapshot(&mut unsupported), Err(MIG_NOT_SUPPORTED));
    assert_eq!(ctl_write(PID, b"dirtylog on"), Err(MIG_NOT_SUPPORTED));

    port::proc_mig::set_hooks(&MOCK);

    // -- With hooks the pid dir advertises the binary pair, read-only.
    let entries = pid_listing(PID);
    let names: Vec<&str> = entries.iter().map(|e| e.0.as_str()).collect();
    assert_eq!(names, ["args", "ctl", "dirty", "note", "notepg", "ns", "snap", "status"]);
    let dirty_entry = entries.iter().find(|e| e.0 == "dirty").unwrap();
    let snap_entry = entries.iter().find(|e| e.0 == "snap").unwrap();
    assert_eq!(dirty_entry.2, 0o400, "dirty is read-only");
    assert_eq!(snap_entry.2, 0o600, "snap is the frozen image");
    assert_eq!(dirty_entry.1, PID * 16 + 5);
    assert_eq!(snap_entry.1, PID * 16 + 6);
    let dirty_chan =
        devproc::walk(&devproc::walk(&devproc::attach(), b"7").expect("pid dir"), b"dirty")
            .expect("dirty walks");
    assert!(devproc::open(&dirty_chan, OWRITE).is_err(), "dirty never opens for writing");

    // -- dirtylog on arms the arch side; the malformed spellings refuse.
    assert_eq!(ctl_write(PID, b"dirtylog on").expect("dirtylog on"), 11);
    assert!(mock_proc(PID).1, "dirty tracking armed");
    assert_eq!(ctl_write(PID, b"dirtylog sideways"), Err("devproc: ctl dirtylog needs on or off"));
    assert_eq!(ctl_write(PID, b"dirtylog on now"), Err("devproc: malformed ctl write"));

    // -- First dirty read: two segments, three dirty heap pages, one
    //    cleared-on-read Array container and exactly one shootdown.
    let mut dirty = open_pid_file(PID, b"dirty", OREAD);
    let blob = read_snapshot(&mut dirty).expect("dirty reads");
    let hdr = DirtyMapHeader::decode(&blob[..DirtyMapHeader::LEN]).unwrap();
    assert_eq!(hdr.arch, MigArch::X86_64);
    assert_eq!(hdr.domain, DirtyDomain::ProcessMm);
    assert_eq!(hdr.flags, DIRTY_FLAG_CLEARED_ON_READ, "running harvest is never final");
    assert_eq!(hdr.generation, 1);
    assert_eq!(hdr.dirty_page_count, 3);
    assert_eq!(hdr.segment_count, 2);
    assert_eq!(hdr.container_count, 1);
    assert_eq!(hdr.proc_sec_flags, PROC_SEC_RFCKEY);
    assert_eq!(hdr.mm_epoch, 0x99);

    let mut off = DirtyMapHeader::LEN;
    let text = DirtySegmentDesc::decode(&blob[off..]).unwrap();
    assert_eq!(text, text_segment());
    off += DirtySegmentDesc::LEN;
    let heap = DirtySegmentDesc::decode(&blob[off..]).unwrap();
    assert_eq!(heap, heap_segment());
    off += DirtySegmentDesc::LEN;
    validate_dirty_segment_set(&[text, heap]).expect("canonical segment set");

    let (pages, end) = decode_containers(&blob, off, hdr.container_count);
    assert_eq!(end, blob.len(), "the stream is exactly header + segments + containers");
    assert_eq!(hdr.roaring_byte_len as usize, blob.len() - off);
    assert_eq!(pages, vec![0x2000, 0x2007, 0x203F], "exact dirty VPNs");

    assert_eq!(mock_proc(PID).2, 1, "one synchronous shootdown for the clear");
    assert!(!mock_proc(PID).0, "a running process is not frozen");

    // -- Cleared-on-read: the same read again sees an empty delta; every
    //    clear still paid its shootdown (no skipped TLB barrier).
    let blob = read_snapshot(&mut dirty).expect("second dirty read");
    let hdr = DirtyMapHeader::decode(&blob[..DirtyMapHeader::LEN]).unwrap();
    assert_eq!(hdr.flags, DIRTY_FLAG_CLEARED_ON_READ);
    assert_eq!(hdr.dirty_page_count, 0, "cleared pages are not re-reported");
    assert_eq!(hdr.container_count, 0);
    assert_eq!(hdr.generation, 2);
    assert_eq!(mock_proc(PID).2, 2, "each clear ran its own shootdown");

    // -- snap refuses a running process (Ebusy shape) before any record.
    let mut snap = open_pid_file(PID, b"snap", OREAD);
    assert_eq!(read_snapshot(&mut snap), Err(SNAP_NOT_FROZEN));

    // -- freeze parks the RFMEM group; snap then succeeds and decodes.
    assert_eq!(ctl_write(PID, b"freeze").expect("freeze"), 6);
    assert!(mock_proc(PID).0, "the group is parked");
    assert_eq!(ctl_write(PID, b"freeze now"), Err("devproc: malformed ctl write"));

    let blob = read_snapshot(&mut snap).expect("frozen snap reads");
    let hdr = ProcSnapHeader::decode(&blob[..ProcSnapHeader::LEN]).unwrap();
    assert_eq!(hdr.arch, MigArch::X86_64);
    assert_eq!(hdr.pid, PID as u32);
    assert_eq!(hdr.proc_sec_flags, PROC_SEC_RFCKEY);
    assert_eq!(hdr.thread_count, 2);
    assert_eq!(hdr.fd_count, 3);
    assert_eq!(hdr.ns_mount_count, 1);

    let mut off = ProcSnapHeader::LEN;
    let t0 = ProcSnapThread::decode(&blob[off..]).expect("thread 0");
    assert_eq!(t0, ProcSnapThread { slot: 0, regs: vec![0x11; 64], stack: vec![0x22; 16] });
    off += t0.wire_len();
    let t1 = ProcSnapThread::decode(&blob[off..]).expect("thread 1");
    assert_eq!(t1, ProcSnapThread { slot: 1, regs: vec![0x33; 32], stack: Vec::new() });
    off += t1.wire_len();
    assert_eq!(off - ProcSnapHeader::LEN, hdr.ureg_blob_bytes as usize);

    let fd_start = off;
    let fd0 = SnapFdRecord::decode(&blob[fd_start..]).unwrap();
    assert_eq!(fd0, snap_fd_stateful());
    let fd1 = SnapFdRecord::decode(&blob[fd_start + SnapFdRecord::LEN..]).unwrap();
    assert_eq!(fd1, snap_fd_stateless());
    let fd2 = SnapFdRecord::decode(&blob[fd_start + 2 * SnapFdRecord::LEN..]).unwrap();
    assert_eq!(fd2, snap_fd_local());
    assert_eq!(classify(&fd0), FD_KIND_STATEFUL);
    assert_eq!(classify(&fd1), FD_KIND_STATELESS);
    assert_eq!(classify(&fd2), FD_KIND_LOCAL_DEV);

    let ns_start = fd_start + hdr.fd_count as usize * SnapFdRecord::LEN;
    let mount = NsMountEntry::decode(&blob[ns_start..]).expect("mount entry");
    assert_eq!(
        mount,
        NsMountEntry {
            mount_slot: 1,
            flags: 0,
            spec: b"/n/local".to_vec(),
            mount_point: b"/n".to_vec(),
        }
    );
    assert_eq!(mount.wire_len(), hdr.ns_blob_bytes as usize);
    assert_eq!(ns_start + hdr.ns_blob_bytes as usize, blob.len());

    // -- A frozen dirty pass is final and labelled so.
    let mut dirty = open_pid_file(PID, b"dirty", OREAD);
    let blob = read_snapshot(&mut dirty).expect("frozen dirty read");
    let hdr = DirtyMapHeader::decode(&blob[..DirtyMapHeader::LEN]).unwrap();
    assert_eq!(
        hdr.flags,
        DIRTY_FLAG_FROZEN_FINAL | DIRTY_FLAG_CLEARED_ON_READ,
        "the frozen pass carries FROZEN_FINAL"
    );

    // -- thaw resumes the group; dirtylog off disarms it.
    assert_eq!(ctl_write(PID, b"thaw").expect("thaw"), 4);
    assert!(!mock_proc(PID).0);
    assert_eq!(ctl_write(PID, b"dirtylog off").expect("dirtylog off"), 12);
    assert!(!mock_proc(PID).1);

    // -- Security invariant: factotum (private) and noswap refuse on both
    //    files, and the dirty refusal happens before any shootdown.
    for pid in [PID_PRIVATE, PID_NOSWAP] {
        let mut d = open_pid_file(pid, b"dirty", OREAD);
        assert_eq!(read_snapshot(&mut d), Err(NON_MIGRATABLE));
        assert_eq!(mock_proc(pid).2, 0, "refused before touching page tables");
        let mut s = open_pid_file(pid, b"snap", OREAD);
        assert_eq!(read_snapshot(&mut s), Err(NON_MIGRATABLE));
    }
}

fn classify(fd: &SnapFdRecord) -> u8 {
    match fd.payload {
        SnapFdPayload::Stateful { .. } => FD_KIND_STATEFUL,
        SnapFdPayload::Stateless { .. } => FD_KIND_STATELESS,
        SnapFdPayload::LocalSynthetic { .. } => FD_KIND_LOCAL_DEV,
    }
}

/// Decode the Roaring containers starting at `off`, returning the exact
/// virtual page list and the byte offset one past the last container.
fn decode_containers(blob: &[u8], mut off: usize, count: u16) -> (Vec<u64>, usize) {
    let mut pages = Vec::new();
    for _ in 0..count {
        let hdr = RoaringContainerHdr::decode(&blob[off..]).unwrap();
        off += RoaringContainerHdr::LEN;
        let payload = &blob[off..off + hdr.payload_byte_len as usize];
        match hdr.kind {
            RoaringContainerKind::Array => {
                for chunk in payload.chunks_exact(2) {
                    let low = u16::from_le_bytes([chunk[0], chunk[1]]) as u64;
                    pages.push(((hdr.high_key as u64) << 16) | low);
                }
            }
            RoaringContainerKind::Bitmap => {
                for (i, byte) in payload.iter().enumerate() {
                    for bit in 0..8u64 {
                        if (byte & (1 << bit)) != 0 {
                            pages.push(((hdr.high_key as u64) << 16) | ((i as u64) * 8 + bit));
                        }
                    }
                }
            }
            RoaringContainerKind::Run => panic!("encoder never emits Run containers"),
        }
        off += hdr.payload_byte_len as usize;
        let pad = (8 - (hdr.payload_byte_len as usize & 7)) & 7;
        assert!(blob[off..off + pad].iter().all(|&b| b == 0), "zero padding");
        off += pad;
    }
    (pages, off)
}

// ---------------------------------------------------------------------------
// 2. The dirty encoder: Roaring promotion, high-key split, validation
// ---------------------------------------------------------------------------

#[test]
fn proc_dirty_stream_containers_and_fail_closed() {
    let big_heap = DirtySegmentDesc {
        base_page: 0x2000,
        page_count: 0x2_0000,
        seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE | SEG_FLAG_SHARED,
        volatility: VolatilityClass::Volatile,
        backing_score: [0; 32],
    };
    let mut dirty: Vec<u64> = (0..5000).map(|i| 0x2000 + i).collect();
    dirty.push(0x1_0005);
    dirty.push(0x2000); // a duplicate the bitmap must absorb

    let data = ProcDirtyData {
        arch: MigArch::Aarch64,
        frozen: true,
        cleared: true,
        generation: 9,
        mm_epoch: 3,
        proc_sec_flags: PROC_SEC_RFCKEY | PROC_SEC_RFNOLEGACY,
        segments: vec![text_segment(), big_heap],
        dirty_vpages: dirty,
    };
    let blob = encode_proc_dirty(&data).expect("dirty encodes");
    let hdr = DirtyMapHeader::decode(&blob[..DirtyMapHeader::LEN]).unwrap();
    assert_eq!(
        hdr.flags,
        DIRTY_FLAG_FROZEN_FINAL | DIRTY_FLAG_CLEARED_ON_READ | DIRTY_FLAG_HAS_SHARED_SEG
    );
    assert_eq!(hdr.dirty_page_count, 5001, "duplicates are absorbed");
    assert_eq!(hdr.container_count, 2, "one 256 MiB chunk each side of the split");

    let containers_off = DirtyMapHeader::LEN + 2 * DirtySegmentDesc::LEN;
    let first = RoaringContainerHdr::decode(&blob[containers_off..]).unwrap();
    assert_eq!(first.high_key, 0);
    assert_eq!(first.kind, RoaringContainerKind::Bitmap, "> 4096 pages promotes");
    assert_eq!(first.cardinality_minus_one, 4999);
    assert_eq!(first.payload_byte_len, 8192);
    let after_first = containers_off + RoaringContainerHdr::LEN + 8192;
    let second = RoaringContainerHdr::decode(&blob[after_first..]).unwrap();
    assert_eq!(second.high_key, 1, "the high-key split");
    assert_eq!(second.kind, RoaringContainerKind::Array);
    assert_eq!(second.cardinality_minus_one, 0, "the lone page 0x1_0005");

    let (pages, end) = decode_containers(&blob, containers_off, hdr.container_count);
    assert_eq!(end, blob.len());
    let mut want: Vec<u64> = (0..5000).map(|i| 0x2000 + i).collect();
    want.push(0x1_0005);
    assert_eq!(pages, want);

    // Venti-backed text transfers by score, never by page.
    let mut bad = data.clone();
    bad.segments = vec![text_segment(), heap_segment()];
    bad.dirty_vpages = vec![0x1001];
    assert_eq!(encode_proc_dirty(&bad), Err("proc_mig: dirty page in an immutable Venti segment"));

    bad.dirty_vpages = vec![0x10];
    assert_eq!(encode_proc_dirty(&bad), Err("proc_mig: dirty page outside the segment table"));

    bad.segments = vec![
        DirtySegmentDesc { base_page: 0x2000, page_count: 0x100, ..heap_segment() },
        DirtySegmentDesc { base_page: 0x2050, page_count: 0x10, ..heap_segment() },
    ];
    bad.dirty_vpages.clear();
    assert_eq!(encode_proc_dirty(&bad), Err("proc_mig: invalid dirty segment table"));

    let mut private = data.clone();
    private.proc_sec_flags = PROC_SEC_PRIVATE;
    assert_eq!(encode_proc_dirty(&private), Err(NON_MIGRATABLE));
    private.proc_sec_flags = PROC_SEC_NOSWAP;
    assert_eq!(encode_proc_dirty(&private), Err(NON_MIGRATABLE));

    let mut high = data.clone();
    let high_page: u64 = 0x7_ffff_fff9; // a 47-bit user stack page
    high.segments = vec![DirtySegmentDesc {
        base_page: high_page,
        page_count: 1,
        ..heap_segment()
    }];
    high.dirty_vpages = vec![high_page];
    let blob = encode_proc_dirty(&high).expect("a 47-bit stack page encodes");
    let hdr = DirtyMapHeader::decode(&blob[..DirtyMapHeader::LEN]).unwrap();
    assert_eq!(hdr.dirty_page_count, 1);
    let stack_off = DirtyMapHeader::LEN + DirtySegmentDesc::LEN;
    let stack = RoaringContainerHdr::decode(&blob[stack_off..]).unwrap();
    assert_eq!(stack.high_key, (high_page >> 16) as u32);
    let (pages, _) = decode_containers(&blob, stack_off, hdr.container_count);
    assert_eq!(pages, vec![high_page]);

    let mut too_high = data.clone();
    too_high.dirty_vpages = vec![0x1_0000_0000_0000];
    assert_eq!(
        encode_proc_dirty(&too_high),
        Err("proc_mig: dirty page outside the 48-bit page range")
    );
}

// ---------------------------------------------------------------------------
// 3. The snapshot encoder's fail-closed rules
// ---------------------------------------------------------------------------

#[test]
fn proc_snap_encoder_fail_closed() {
    let frozen = ProcSnapData {
        arch: MigArch::Aarch64,
        pid: 42,
        sec_flags: PROC_SEC_RFNOLEGACY,
        frozen: true,
        threads: vec![ProcSnapThread { slot: 0, regs: vec![1; 8], stack: Vec::new() }],
        fds: vec![snap_fd_local()],
        ns_mounts: Vec::new(),
    };
    let blob = encode_proc_snap(&frozen).expect("a frozen snapshot encodes");
    let hdr = ProcSnapHeader::decode(&blob[..ProcSnapHeader::LEN]).unwrap();
    assert_eq!(hdr.proc_sec_flags, PROC_SEC_RFNOLEGACY);
    assert_eq!(hdr.thread_count, 1);
    assert_eq!(hdr.fd_count, 1);

    let mut running = frozen.clone();
    running.frozen = false;
    assert_eq!(encode_proc_snap(&running), Err(SNAP_NOT_FROZEN));

    let mut private = frozen.clone();
    private.sec_flags = PROC_SEC_PRIVATE;
    assert_eq!(encode_proc_snap(&private), Err(NON_MIGRATABLE));
    private.sec_flags = PROC_SEC_PRIVATE | PROC_SEC_NOSWAP | PROC_SEC_RFCKEY;
    assert_eq!(encode_proc_snap(&private), Err(NON_MIGRATABLE));

    let mut dup_fd = frozen.clone();
    dup_fd.fds.push(snap_fd_local());
    assert_eq!(encode_proc_snap(&dup_fd), Err("proc_mig: duplicate snapshot fd"));

    let mut dup_thread = frozen.clone();
    dup_thread.threads.push(ProcSnapThread { slot: 0, regs: Vec::new(), stack: Vec::new() });
    assert_eq!(encode_proc_snap(&dup_thread), Err("proc_mig: duplicate snapshot thread slot"));

    let mut bad_mount = frozen.clone();
    bad_mount.ns_mounts.push(NsMountEntry {
        mount_slot: 1,
        flags: 1,
        spec: b"x".to_vec(),
        mount_point: b"y".to_vec(),
    });
    assert_eq!(encode_proc_snap(&bad_mount), Err("proc_mig: unknown mount-namespace flags"));
}
