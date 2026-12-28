//! `/proc/<pid>/snap` canonical `R9PSNAP\0` envelope: reserved-zero version,
//! u32 fd and mount counts, and a mandatory trailing `R9LOGIN\0` identity block.

use crypto::identity::login::{ParsedLogin, SessionId};
use crypto::identity::{
    BundledCertificate, CertificateFields, CertificateRef, Domain, IssuerId, KeyId, ParsedCredential, Serial,
    Subject, Uid,
};
use crypto::key::{DalekEd25519, Ed25519Signer};
use ds::idset64::IdSet64;
use port::dat::{Chan, DEV_CONS, DEV_ENV, DEV_ROOT, Qid};
use port::fid::{StatefulHandle, VolatilityClass};
use port::migration_wire::{
    DirtySegmentDesc, MAX_SNAP_BYTES, MAX_SNAP_FDS, MAX_SNAP_NS_MOUNTS, MigArch, MigWireError,
    PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, PSNAP_IDENTITY_MAGIC, PSNAP_MAX_IDENTITY_BYTES,
    ProcSnapHeader, SEG_FLAG_READ, SEG_FLAG_WRITE, SnapFdPayload, SnapFdRecord,
};
use port::pgrp::{
    MCREATE, MAFTER, MBEFORE, MNT_MESH_SOFT, MountRecordKind, MREPL, Pgrp,
};
use port::proc_mig::{
    AeadStageRecord, ESNAPTOOBIG, FD_FLAG_CEXEC, FD_FLAG_RCLOSE, FD_FLAG_SHARED_FGRP, FD_FLAG_UNTRUSTED_WIRE,
    MigSegmentsLayout, NON_MIGRATABLE, NS_FLAG_KNOWN_MASK, NsMountEntry, ProcSnapData, ProcSnapThread,
    SnapFdAux, SnapPipeState, SnapProcExt, THREAD_FLAG_HAS_NOTIFY_HANDLER, THREAD_FLAG_NOTIFIED,
    THREAD_FLAG_RFSTACK, ThreadExtMeta, decode_proc_snap, encode_proc_snap,
};

fn mounts(n: u32, first_slot: u32) -> Vec<NsMountEntry> {
    (0..n)
        .map(|i| NsMountEntry {
            mount_slot: first_slot + i,
            flags: 0,
            spec: format!("/srv/s{i}").into_bytes(),
            mount_point: format!("/n/p{i}").into_bytes(),
        })
        .collect()
}

fn fds(n: u32, slot: u32) -> Vec<SnapFdRecord> {
    (0..n)
        .map(|fd| SnapFdRecord {
            fd,
            open_mode: 2,
            mount_slot: slot + fd % 3,
            offset: fd as u64 * 8,
            payload: if fd % 2 == 0 {
                SnapFdPayload::LocalSynthetic { dev_letter: b'c', sub_kind: 1 }
            } else {
                SnapFdPayload::Stateful {
                    handle: StatefulHandle { slot_idx: fd as u16, r#gen: 1, shard_id: 0, flags: 0, epoch: 1 },
                    lease_generation: 3,
                    volatility: VolatilityClass::Leased,
                    chan_untrusted_wire: false,
                }
            },
        })
        .collect()
}

fn data(ns_mounts: Vec<NsMountEntry>, fds: Vec<SnapFdRecord>) -> ProcSnapData {
    ProcSnapData {
        arch: MigArch::Aarch64,
        pid: 42,
        sec_flags: 0,
        frozen: true,
        threads: vec![ProcSnapThread { slot: 0, regs: vec![7; 16], stack: Vec::new() }],
        fds,
        ns_mounts,
        ext: None,
    }
}

/// Decode a whole canonical stream the way a target does: header, threads,
/// fd records, mount records, then the mandatory trailing identity block.
fn decode(blob: &[u8]) -> (Vec<SnapFdRecord>, Vec<NsMountEntry>) {
    let (hdr, identity_len) =
        ProcSnapHeader::decode_with_identity(&blob[..ProcSnapHeader::LEN]).expect("header");
    assert_eq!(hdr.total_len(identity_len) as usize, blob.len());
    let data_end = hdr.data_len() as usize;
    let mut at = ProcSnapHeader::LEN;
    for _ in 0..hdr.thread_count {
        at += ProcSnapThread::decode(&blob[at..data_end]).unwrap().wire_len();
    }
    let fds = (0..hdr.fd_count)
        .map(|_| {
            let r = SnapFdRecord::decode(&blob[at..at + SnapFdRecord::LEN]).unwrap();
            at += SnapFdRecord::LEN;
            r
        })
        .collect();
    let ns_start = at;
    let mounts = (0..hdr.ns_mount_count)
        .map(|_| {
            let m = NsMountEntry::decode(&blob[at..data_end]).unwrap();
            at += m.wire_len();
            m
        })
        .collect();
    assert_eq!(at, data_end);
    assert_eq!((at - ns_start) as u32, hdr.ns_blob_bytes);
    assert!(blob.len() > data_end);
    (fds, mounts)
}

#[test]
fn a_full_snapshot_round_trips_as_canonical_identity() {
    let d = data(mounts(MAX_SNAP_NS_MOUNTS as u32, 0), fds(MAX_SNAP_FDS as u32, 0));
    let block = login_block();
    let blob = encode_proc_snap(&d, &block).unwrap();
    assert_eq!(decode(&blob), (d.fds.clone(), d.ns_mounts.clone()));
    assert_eq!(&blob[..8], &PSNAP_IDENTITY_MAGIC);
    assert_eq!(&blob[8..10], &[0, 0]);
    let hdr = ProcSnapHeader::decode(&blob[..ProcSnapHeader::LEN]).unwrap();
    assert_eq!(hdr.total_len(block.len() as u32), blob.len() as u64);
    assert_eq!(&blob[blob.len() - block.len()..], block.as_slice());
    let (dec, principal) = decode_proc_snap(&blob).unwrap();
    assert_eq!(principal, ParsedLogin::decode(&block).unwrap().login);
    assert_eq!(dec.fds, d.fds);
    assert_eq!(dec.ns_mounts, d.ns_mounts);
}

/// Mount slots past u16 (70,000 and up) travel as full u32 slots.
#[test]
fn mount_slots_past_u16_round_trip() {
    let d = data(mounts(300, 70_000), fds(40, 70_100));
    let block = login_block();
    let blob = encode_proc_snap(&d, &block).unwrap();
    let (got_fds, got_mounts) = decode(&blob);
    assert_eq!(got_mounts, d.ns_mounts);
    assert_eq!(got_fds, d.fds);
    assert_eq!(got_mounts.last().unwrap().mount_slot, 70_299);
}

/// A mount record's slot high half sits in bytes 12..14; the last two bytes
/// stay reserved.
#[test]
fn mount_record_slot_high_half_and_reserve_are_checked() {
    let mut v1 = vec![0u8; 16];
    v1[0..2].copy_from_slice(&513u16.to_le_bytes());
    v1[4..8].copy_from_slice(&3u32.to_le_bytes());
    v1[8..12].copy_from_slice(&2u32.to_le_bytes());
    v1.extend_from_slice(b"/sv\0\0\0\0\0/n\0\0\0\0\0\0");
    let m = NsMountEntry::decode(&v1).unwrap();
    assert_eq!((m.mount_slot, m.spec.as_slice(), m.mount_point.as_slice()), (513, b"/sv".as_slice(), b"/n".as_slice()));
    let mut out = Vec::new();
    m.encode(&mut out).unwrap();
    assert_eq!(out, v1, "a slot below 65,536 encodes as v1 bytes");

    let wide = NsMountEntry { mount_slot: u32::MAX, ..m.clone() };
    let mut out = Vec::new();
    wide.encode(&mut out).unwrap();
    assert_eq!(NsMountEntry::decode(&out).unwrap(), wide);
    let mut bad = v1.clone();
    bad[14] = 1;
    assert_eq!(NsMountEntry::decode(&bad), Err("proc_mig: malformed mount record"));
}

/// 8192 mount entries is the cap and fits one write with typical paths;
/// the same count with 255-byte paths is over MAX_SNAP_BYTES and refused
/// whole, never truncated.
#[test]
fn the_mount_cap_is_8192_and_an_over_long_snapshot_is_refused() {
    assert_eq!(MAX_SNAP_NS_MOUNTS, 8192);
    assert_eq!(MAX_SNAP_BYTES, 1024 * 1024 - port::devmnt::IOHDRSZ);
    let block = login_block();
    let full = data(mounts(8192, 0), Vec::new());
    let blob = encode_proc_snap(&full, &block).unwrap();
    assert!(blob.len() <= MAX_SNAP_BYTES as usize);
    assert_eq!(decode(&blob).1, full.ns_mounts);

    let long = |n: u32| {
        let mut m = mounts(n, 0);
        for e in &mut m {
            e.spec.resize(255, b'x');
            e.mount_point.resize(255, b'y');
        }
        data(m, Vec::new())
    };
    assert_eq_oversize(encode_proc_snap(&long(8192), &block));
    assert!(ESNAPTOOBIG.contains(&MAX_SNAP_BYTES.to_string()), "the error names the limit");
    assert!(encode_proc_snap(&long(1900), &block).unwrap().len() <= MAX_SNAP_BYTES as usize);
    assert_eq!(encode_proc_snap(&long(2000), &block), Err(ESNAPTOOBIG));
}

fn assert_eq_oversize(result: port::Result<Vec<u8>>) {
    assert_eq!(result, Err(ESNAPTOOBIG));
}

#[test]
fn counts_over_the_caps_are_refused() {
    let block = login_block();
    let over = data(mounts(MAX_SNAP_NS_MOUNTS as u32 + 1, 0), Vec::new());
    assert_eq!(encode_proc_snap(&over, &block), Err("proc_mig: invalid snapshot mount count"));
    let over = data(Vec::new(), fds(MAX_SNAP_FDS as u32 + 1, 0));
    assert_eq!(encode_proc_snap(&over, &block), Err("proc_mig: invalid snapshot fd count"));
}

// ---------------------------------------------------------------------------
// Extended snapshot codecs (`R9PEXT01`, `R9SEGS01`) and extended records
// ---------------------------------------------------------------------------

fn login_block() -> Vec<u8> {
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
    ParsedLogin::encode(&credential, SessionId([1; 16]), domain, &groups).unwrap()
}

fn empty_layout() -> MigSegmentsLayout {
    MigSegmentsLayout { segments: Vec::new(), heap: (0, 0), stack: (0, 0), tos: (0, 0), entry: 0 }
}

fn full_segments() -> MigSegmentsLayout {
    MigSegmentsLayout {
        segments: vec![DirtySegmentDesc {
            base_page: 0x100,
            page_count: 0x10,
            seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE,
            volatility: VolatilityClass::Volatile,
            backing_score: [0; 32],
        }],
        heap: (0x10_0000, 0x20_0000),
        stack: (0x7000_0000, 0x7400_0000),
        tos: (0x7800_0000, 0x7801_0000),
        entry: 0x1000,
    }
}

fn rich_ext() -> SnapProcExt {
    SnapProcExt {
        name: b"prog".to_vec(),
        user: b"glenda".to_vec(),
        argv: b"prog\0-a\0".to_vec(),
        cwd: b"/usr/glenda".to_vec(),
        root: b"/".to_vec(),
        noattach: true,
        env: vec![
            (b"HOME".to_vec(), b"/usr/glenda".to_vec()),
            (b"TERM".to_vec(), b"vt".to_vec()),
        ],
        segments: full_segments(),
        thread_ext: vec![ThreadExtMeta {
            tid: 0,
            flags: THREAD_FLAG_RFSTACK | THREAD_FLAG_NOTIFIED | THREAD_FLAG_HAS_NOTIFY_HANDLER,
            notify_handler: 0xdead_beef,
            note_ureg: 0x1234,
            note_stack_lo: 0x7000,
            note_stack_hi: 0x8000,
            sleep_rem_ms: 12,
            alarm_rem_ms: 34,
            tos_page: vec![0xAB; 4096],
            private_stack_pages: vec![(0x7000, vec![0xCD; 4096])],
            errstr: b"oops".to_vec(),
            pending_notes: vec![b"note1".to_vec(), b"note2".to_vec()],
        }],
        fd_aux: vec![SnapFdAux {
            fd: 3,
            chan_flags: FD_FLAG_CEXEC | FD_FLAG_RCLOSE | FD_FLAG_UNTRUSTED_WIRE | FD_FLAG_SHARED_FGRP,
            shared_off_group: 7,
            pipe_group_id: 5,
            pipe_end: 1,
            path: b"#|/data1".to_vec(),
        }],
        pipes: vec![SnapPipeState {
            pipe_group_id: 5,
            end0_closed: false,
            end1_closed: true,
            q0: b"inbound".to_vec(),
            q1: vec![0xEE; 100],
        }],
    }
}

fn rich_data() -> ProcSnapData {
    ProcSnapData {
        arch: MigArch::Aarch64,
        pid: 42,
        sec_flags: 0,
        frozen: true,
        threads: vec![ProcSnapThread { slot: 0, regs: vec![7; 16], stack: Vec::new() }],
        fds: fds(1, 0),
        ns_mounts: vec![NsMountEntry {
            mount_slot: 1,
            flags: 0x0003 | 0x0004 | 0x0010 | 0x0020 | (2 << 8),
            spec: b"/n/local".to_vec(),
            mount_point: b"/n".to_vec(),
        }],
        ext: Some(rich_ext()),
    }
}

#[test]
fn extended_snapshot_round_trips_with_identity() {
    assert_eq!(NS_FLAG_KNOWN_MASK, 0x0337);
    let d = rich_data();
    let block = login_block();
    let blob = encode_proc_snap(&d, &block).unwrap();
    let (dec, principal) = decode_proc_snap(&blob).expect("canonical decode");
    assert_eq!(principal, ParsedLogin::decode(&block).unwrap().login);
    assert_eq!(dec, d);
    let hdr = ProcSnapHeader::decode(&blob[..ProcSnapHeader::LEN]).unwrap();
    assert_eq!(hdr.total_len(block.len() as u32), blob.len() as u64);
}

#[test]
fn extended_snapshot_decode_rejects_malformed_wire() {
    let d = rich_data();
    let block = login_block();
    let blob = encode_proc_snap(&d, &block).unwrap();
    assert!(decode_proc_snap(&blob[..blob.len() - 1]).is_err(), "truncated");
    assert!(decode_proc_snap(&[blob.as_slice(), &[0]].concat()).is_err(), "trailing byte");
    let mut bad = blob.clone();
    bad[0] ^= 0xff;
    assert!(decode_proc_snap(&bad).is_err(), "bad snapshot magic");

    let too_big = vec![0u8; MAX_SNAP_BYTES as usize + 1];
    assert_eq!(decode_proc_snap(&too_big), Err(ESNAPTOOBIG));

    for flags in [PROC_SEC_PRIVATE, PROC_SEC_NOSWAP] {
        let mut bad = blob.clone();
        bad[12..16].copy_from_slice(&flags.to_le_bytes());
        assert_eq!(decode_proc_snap(&bad), Err(NON_MIGRATABLE));
    }

    let mut bad_flags = d.clone();
    bad_flags.ns_mounts[0].flags = 0x0008;
    assert_eq!(encode_proc_snap(&bad_flags, &block), Err("proc_mig: unknown mount-namespace flags"));
    bad_flags.ns_mounts[0].flags = 0x0300;
    assert_eq!(encode_proc_snap(&bad_flags, &block), Err("proc_mig: unknown mount-namespace flags"));

    let hdr = ProcSnapHeader::decode(&blob[..ProcSnapHeader::LEN]).unwrap();
    let ns_start = ProcSnapHeader::LEN + hdr.ureg_blob_bytes as usize + hdr.fd_count as usize * SnapFdRecord::LEN;
    let mut bad = blob.clone();
    bad[ns_start + 2..ns_start + 4].copy_from_slice(&0x0008u16.to_le_bytes());
    assert!(decode_proc_snap(&bad).is_err(), "unknown decoded mount flags");

    let mut min = rich_data();
    min.ns_mounts.clear();
    min.ext = Some(SnapProcExt {
        name: b"x".to_vec(),
        user: b"glenda".to_vec(),
        argv: Vec::new(),
        cwd: Vec::new(),
        root: Vec::new(),
        noattach: false,
        env: Vec::new(),
        segments: empty_layout(),
        thread_ext: Vec::new(),
        fd_aux: Vec::new(),
        pipes: Vec::new(),
    });
    let minblob = encode_proc_snap(&min, &block).unwrap();
    let hdr = ProcSnapHeader::decode(&minblob[..ProcSnapHeader::LEN]).unwrap();
    let ext_start = ProcSnapHeader::LEN + hdr.ureg_blob_bytes as usize + hdr.fd_count as usize * SnapFdRecord::LEN;
    let mut bad = minblob.clone();
    bad[ext_start + 64 + 1] = 1;
    assert!(decode_proc_snap(&bad).is_err(), "nonzero ext padding");
    let mut bad = minblob.clone();
    bad[ext_start] ^= 1;
    assert!(decode_proc_snap(&bad).is_err(), "bad ext magic");
    let mut bad = minblob.clone();
    bad[ext_start + 80] ^= 1;
    assert!(decode_proc_snap(&bad).is_err(), "bad segments magic in ext");
}

#[test]
fn migration_codecs_round_trip_and_reject_bad_wire() {
    let layout = full_segments();
    let bytes = layout.to_bytes().unwrap();
    assert_eq!(MigSegmentsLayout::decode(&bytes).unwrap(), layout);
    assert!(MigSegmentsLayout::decode(&bytes[..bytes.len() - 1]).is_err());
    let mut bad = bytes.clone();
    bad[0] ^= 1;
    assert!(MigSegmentsLayout::decode(&bad).is_err());
    let mut bad = bytes.clone();
    bad[72] = 1;
    assert!(MigSegmentsLayout::decode(&bad).is_err());
    let mut bad_layout = layout.clone();
    bad_layout.heap = (10, 5);
    assert!(bad_layout.to_bytes().is_err());

    let rec = AeadStageRecord {
        vpage: 0x1234,
        session_id: 7,
        key_gen: 2,
        seq_nonce: 9,
        pkt_page_idx: 3,
        round: 4,
        ciphertext: core::array::from_fn(|i| i as u8),
    };
    let bytes = rec.to_bytes().unwrap();
    assert_eq!(bytes.len(), AeadStageRecord::LEN);
    assert_eq!(AeadStageRecord::decode(&bytes).unwrap(), rec);
    assert!(AeadStageRecord::decode(&bytes[..bytes.len() - 1]).is_err());
    let mut bad = bytes.clone();
    bad[28] = 1;
    assert!(AeadStageRecord::decode(&bad).is_err());

    let ext = rich_ext();
    let bytes = ext.to_bytes().unwrap();
    assert_eq!(SnapProcExt::decode(&bytes).unwrap(), ext);
    let mut bad = bytes.clone();
    bad[0] ^= 1;
    assert!(SnapProcExt::decode(&bad).is_err());
    assert!(SnapProcExt::decode(&bytes[..bytes.len() - 1]).is_err());
    let mut bad = bytes.clone();
    bad[10] = 1;
    assert!(SnapProcExt::decode(&bad).is_err(), "ext reserved header byte");
    let mut bad = bytes.clone();
    bad[68] = 1;
    assert!(SnapProcExt::decode(&bad).is_err(), "ext nonzero padding");
    let mut bad = bytes.clone();
    bad[12] = 2;
    assert!(SnapProcExt::decode(&bad).is_err(), "ext bad bool");
}

fn dir_chan(dev: usize, devno: u32, path: u64, name: &[u8]) -> Chan {
    let mut c = Chan::new(dev, Qid { path, vers: 0, typ: 0x80 }, 0);
    c.devno = devno;
    c.path = name.to_vec();
    c
}

#[test]
fn detailed_mount_snapshot_records_exact_replay_metadata() {
    let mut pg = Pgrp::new();
    let n = dir_chan(DEV_ROOT, 0, 9, b"/n");
    let id1 = pg.bind(dir_chan(DEV_ROOT, 0, 1, b"/a"), &n, MBEFORE | MCREATE | MNT_MESH_SOFT).unwrap();
    let id2 = pg.bind(dir_chan(DEV_CONS, 0, 0, b""), &n, MAFTER).unwrap();
    let id3 = pg.bind(dir_chan(DEV_ENV, 0, 0, b""), &n, MBEFORE).unwrap();
    let m = dir_chan(DEV_ROOT, 0, 10, b"/m");
    let id4 = pg.bind(dir_chan(DEV_ROOT, 7, 1, b""), &m, MREPL).unwrap();
    assert!(pg.label_mount(7, 1, b"/srv/x", b"spec"));
    pg.set_noattach();
    assert!(pg.noattach());

    let recs = pg.detailed_mount_snapshot();
    let ids: Vec<u64> = recs.iter().map(|r| r.mount_id).collect();
    assert_eq!(ids, vec![id1, id2, id3, id4], "underlying dir skipped; ascending mount id");
    assert!(ids.iter().all(|&id| id != 0));

    let rec1 = recs.iter().find(|r| r.mount_id == id1).unwrap();
    assert_eq!(rec1.kind, MountRecordKind::LocalBind);
    assert_eq!(rec1.spec, b"/a");
    assert_eq!(rec1.mount_point, b"/n");
    assert_eq!(rec1.flags & 0x3, MBEFORE as u16);
    assert_eq!(rec1.flags & (MCREATE | MNT_MESH_SOFT) as u16, (MCREATE | MNT_MESH_SOFT) as u16);

    let rec2 = recs.iter().find(|r| r.mount_id == id2).unwrap();
    assert_eq!(rec2.kind, MountRecordKind::DevAttach);
    assert_eq!(rec2.spec, b"#c");
    assert_eq!(rec2.flags & 0x3, MAFTER as u16);

    let rec3 = recs.iter().find(|r| r.mount_id == id3).unwrap();
    assert_eq!(rec3.kind, MountRecordKind::DevAttach);
    assert_eq!(rec3.spec, b"#e");
    assert_eq!(rec3.flags & 0x3, MBEFORE as u16);

    let rec4 = recs.iter().find(|r| r.mount_id == id4).unwrap();
    assert_eq!(rec4.kind, MountRecordKind::Remote9p);
    assert_eq!(rec4.spec, b"/srv/x");
    assert_eq!(rec4.mount_point, b"/m");
    assert_eq!(rec4.flags & 0x3, MREPL as u16);
    assert!(pg.noattach());
}


#[test]
fn rejects_r9psnap1_v3_and_r9login3() {
    let d = data(mounts(1, 0), fds(1, 0));
    let block = login_block();
    let canonical = encode_proc_snap(&d, &block).unwrap();
    let hdr = ProcSnapHeader::decode(&canonical[..ProcSnapHeader::LEN]).unwrap();
    let data_end = hdr.data_len() as usize;
    assert_eq!(decode_proc_snap(&canonical).map(|(_, p)| p), Ok(ParsedLogin::decode(&block).unwrap().login));
    for version in [1u16, 2, 3] {
        let mut old = canonical.clone();
        old[..8].copy_from_slice(b"R9PSNAP1");
        old[8..10].copy_from_slice(&version.to_le_bytes());
        assert_eq!(ProcSnapHeader::decode(&old[..ProcSnapHeader::LEN]), Err(MigWireError::BadMagic));
        assert!(decode_proc_snap(&old).is_err());
    }
    let mut version = canonical.clone();
    version[8..10].copy_from_slice(&3u16.to_le_bytes());
    assert_eq!(ProcSnapHeader::decode(&version[..ProcSnapHeader::LEN]), Err(MigWireError::NonZeroReserved));
    let mut old_login = canonical.clone();
    old_login[data_end..data_end + 8].copy_from_slice(b"R9LOGIN3");
    assert!(decode_proc_snap(&old_login).is_err());
    let mut zero = canonical.clone();
    zero[44..48].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(ProcSnapHeader::decode(&zero[..ProcSnapHeader::LEN]), Err(MigWireError::CountExceedsCeiling { count: 0, max: PSNAP_MAX_IDENTITY_BYTES }));
    let mut reserved = canonical.clone();
    reserved[48] = 1;
    assert_eq!(ProcSnapHeader::decode(&reserved[..ProcSnapHeader::LEN]), Err(MigWireError::NonZeroReserved));
}
