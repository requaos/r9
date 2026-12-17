//! `/proc/<pid>/snap` wire v2: u32 fd and mount counts in the header and
//! u32 mount slots in the records, with v1 streams still decoded.

use port::fid::{StatefulHandle, VolatilityClass};
use port::migration_wire::{
    MAX_SNAP_BYTES, MAX_SNAP_FDS, MAX_SNAP_NS_MOUNTS, MigArch, PSNAP_WIRE_V1, PSNAP_WIRE_VERSION, ProcSnapHeader,
    SnapFdPayload, SnapFdRecord,
};
use port::proc_mig::{ESNAPTOOBIG, NsMountEntry, ProcSnapData, ProcSnapThread, encode_proc_snap, encode_proc_snap_as};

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
    }
}

/// Decode a whole stream the way a target does: header (any version),
/// threads, fd records, mount records.
fn decode(blob: &[u8]) -> (u16, Vec<SnapFdRecord>, Vec<NsMountEntry>) {
    let (hdr, version) = ProcSnapHeader::decode_versioned(blob).expect("header");
    let mut at = ProcSnapHeader::LEN;
    for _ in 0..hdr.thread_count {
        at += ProcSnapThread::decode(&blob[at..]).unwrap().wire_len();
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
            let m = NsMountEntry::decode(&blob[at..]).unwrap();
            at += m.wire_len();
            m
        })
        .collect();
    assert_eq!(at, blob.len());
    assert_eq!((at - ns_start) as u32, hdr.ns_blob_bytes);
    (version, fds, mounts)
}

#[test]
fn a_full_snapshot_round_trips_as_v2_and_as_v1() {
    let d = data(mounts(MAX_SNAP_NS_MOUNTS as u32, 0), fds(MAX_SNAP_FDS as u32, 0));
    let v2 = encode_proc_snap(&d).unwrap();
    assert_eq!(decode(&v2), (PSNAP_WIRE_VERSION, d.fds.clone(), d.ns_mounts.clone()));
    let v1 = encode_proc_snap_as(&d, PSNAP_WIRE_V1).unwrap();
    assert_eq!(decode(&v1), (PSNAP_WIRE_V1, d.fds.clone(), d.ns_mounts.clone()));
    assert_eq!(v1[ProcSnapHeader::LEN..], v2[ProcSnapHeader::LEN..], "the records are the same bytes");
}

/// Mount slots past u16 (70,000 and up) travel in v2 and are refused for v1.
#[test]
fn mount_slots_past_u16_need_v2() {
    let d = data(mounts(300, 70_000), fds(40, 70_100));
    let v2 = encode_proc_snap(&d).unwrap();
    let (_, got_fds, got_mounts) = decode(&v2);
    assert_eq!(got_mounts, d.ns_mounts);
    assert_eq!(got_fds, d.fds);
    assert_eq!(got_mounts.last().unwrap().mount_slot, 70_299);
    assert_eq!(encode_proc_snap_as(&d, PSNAP_WIRE_V1), Err("proc_mig: a mount slot past u16 needs snapshot wire v2"));
}

/// A mount record's slot high half sits in bytes v1 reserved (12..14); a
/// hand-built v1 record decodes, the last two bytes stay reserved.
#[test]
fn a_v1_mount_record_decodes_and_the_remaining_reserve_is_checked() {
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
    let full = data(mounts(8192, 0), Vec::new());
    let blob = encode_proc_snap(&full).unwrap();
    assert!(blob.len() <= MAX_SNAP_BYTES as usize);
    assert_eq!(decode(&blob).2, full.ns_mounts);

    let long = |n: u32| {
        let mut m = mounts(n, 0);
        for e in &mut m {
            e.spec.resize(255, b'x');
            e.mount_point.resize(255, b'y');
        }
        data(m, Vec::new())
    };
    assert_eq!(encode_proc_snap(&long(8192)), Err(ESNAPTOOBIG));
    assert!(ESNAPTOOBIG.contains(&MAX_SNAP_BYTES.to_string()), "the error names the limit");
    assert!(encode_proc_snap(&long(1900)).unwrap().len() <= MAX_SNAP_BYTES as usize);
    assert_eq!(encode_proc_snap(&long(2000)), Err(ESNAPTOOBIG));
}

#[test]
fn counts_over_the_caps_are_refused() {
    let over = data(mounts(MAX_SNAP_NS_MOUNTS as u32 + 1, 0), Vec::new());
    assert_eq!(encode_proc_snap(&over), Err("proc_mig: invalid snapshot mount count"));
    let over = data(Vec::new(), fds(MAX_SNAP_FDS as u32 + 1, 0));
    assert_eq!(encode_proc_snap(&over), Err("proc_mig: invalid snapshot fd count"));
}
