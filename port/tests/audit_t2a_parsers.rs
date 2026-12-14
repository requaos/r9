//! Audit T2A tests for `port::elf`, `port::paqfs`, `port::fid`, and `port::proc_mig`:
//! 1. `elf::Header::phdr_at` unchecked `i * phdr_size` overflow panic.
//! 2. `paqfs` missing `DMDIR` mode enforcement in `read_dir`, trailing-`/` `walk`, and `read_at`.
//! 3. `fid::FidTable::shard_count_for_cpus` overflow panic and `open_reclaim_window` stale watcher premature sweep.
//! 4. `proc_mig::NsMountEntry::decode` accepting empty `spec` / `mount_point` rejected by `encode`.

use std::sync::Arc;

use crypto::key::Key;
use port::elf::{self, Machine};
use port::fid::{
    FidEntry, FidTable, clear_reclaim_watchers_for_test, open_reclaim_window, poll_reclaims,
};
use port::paqfs::Paqfs;
use port::proc_mig::NsMountEntry;

#[test]
fn elf_phdr_at_overflow_returns_none() {
    let mut raw = [0u8; 64];
    raw[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
    raw[4] = 2; // ELFCLASS64
    raw[5] = 1; // ELFDATA2LSB
    raw[6] = 1; // EV_CURRENT
    raw[0x10..0x12].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    raw[0x12..0x14].copy_from_slice(&0x3eu16.to_le_bytes()); // EM_X86_64
    raw[0x14..0x18].copy_from_slice(&1u32.to_le_bytes()); // EV_CURRENT
    raw[0x18..0x20].copy_from_slice(&0x20_0000u64.to_le_bytes()); // e_entry
    raw[0x20..0x28].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
    raw[0x36..0x38].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
    raw[0x38..0x3a].copy_from_slice(&2u16.to_le_bytes()); // e_phnum

    let hdr = elf::parse_header(&raw, Machine::X86_64).expect("valid ELF64 header");
    assert_eq!(hdr.phdr_at(0), Some(64));
    assert_eq!(hdr.phdr_at(1), Some(120));
    assert_eq!(hdr.phdr_at(usize::MAX), None);
    assert_eq!(hdr.phdr_at((usize::MAX / 56) + 1), None);
}

// --- Minimal synthetic paqfs builder ---
const BSIZE: usize = 512;
const HEADER_SIZE: usize = 44;
const TRAILER_SIZE: usize = 28;
const BLOCK_HDR: usize = 12;
const HEADER_MAGIC: u32 = 0x529AB12B;
const BLOCK_MAGIC: u32 = 0x198A1CBF;
const TRAILER_MAGIC: u32 = 0x6B46E688;
const TYPE_DIR: u8 = 0;
const TYPE_PTR: u8 = 2;
const ENC_NO: u8 = 0;
const DMDIR: u32 = 0x8000_0000;

fn adler32_seed0(buf: &[u8]) -> u32 {
    let mut s1: u32 = 0;
    let mut s2: u32 = 0;
    for &b in buf {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn put_dir_entry(
    payload: &mut [u8],
    p: usize,
    qid: u32,
    mode: u32,
    length: u32,
    offset: u32,
    name: &[u8],
) -> usize {
    let uid = b"u";
    let gid = b"g";
    let size = 28 + name.len() + uid.len() + gid.len();
    payload[p..p + 2].copy_from_slice(&(size as u16).to_be_bytes());
    payload[p + 2..p + 6].copy_from_slice(&qid.to_be_bytes());
    payload[p + 6..p + 10].copy_from_slice(&mode.to_be_bytes());
    payload[p + 10..p + 14].copy_from_slice(&0u32.to_be_bytes());
    payload[p + 14..p + 18].copy_from_slice(&length.to_be_bytes());
    payload[p + 18..p + 22].copy_from_slice(&offset.to_be_bytes());
    let mut q = p + 22;
    for s in [name, uid.as_slice(), gid.as_slice()] {
        payload[q..q + 2].copy_from_slice(&((s.len() + 2) as u16).to_be_bytes());
        payload[q + 2..q + 2 + s.len()].copy_from_slice(s);
        q += 2 + s.len();
    }
    size
}

fn build_paq_with_empty_file_and_dir() -> Vec<u8> {
    let mut img = vec![0u8; HEADER_SIZE];
    img[0..4].copy_from_slice(&HEADER_MAGIC.to_be_bytes());
    img[4..6].copy_from_slice(&1u16.to_be_bytes());
    img[6..8].copy_from_slice(&(BSIZE as u16).to_be_bytes());
    img[12..17].copy_from_slice(b"audit");

    let mut add_block = |typ: u8, payload: &[u8]| -> u32 {
        let off = img.len() as u32;
        let mut full = vec![0u8; BSIZE];
        full[..payload.len()].copy_from_slice(payload);
        let mut hdr = [0u8; BLOCK_HDR];
        hdr[0..4].copy_from_slice(&BLOCK_MAGIC.to_be_bytes());
        hdr[4..6].copy_from_slice(&(BSIZE as u16).to_be_bytes());
        hdr[6] = typ;
        hdr[7] = ENC_NO;
        hdr[8..12].copy_from_slice(&adler32_seed0(&full).to_be_bytes());
        img.extend_from_slice(&hdr);
        img.extend_from_slice(&full);
        off
    };

    let empty_ptr_off = add_block(TYPE_PTR, &[0u8; 4]);
    let mut root_ents = vec![0u8; BSIZE];
    let n1 = put_dir_entry(&mut root_ents, 0, 2, 0o644, 0, empty_ptr_off, b"empty");
    // Directory entry with non-zero length in archive metadata
    put_dir_entry(&mut root_ents, n1, 3, DMDIR | 0o755, 16, empty_ptr_off, b"subdir");
    let root_ents_off = add_block(TYPE_DIR, &root_ents);

    let mut root_ptr = [0u8; 4];
    root_ptr.copy_from_slice(&root_ents_off.to_be_bytes());
    let root_ptr_off = add_block(TYPE_PTR, &root_ptr);

    let mut root_blk = vec![0u8; BSIZE];
    put_dir_entry(&mut root_blk, 0, 1, DMDIR | 0o755, 0, root_ptr_off, b"root");
    let root_off = add_block(TYPE_DIR, &root_blk);

    let mut trailer = [0u8; TRAILER_SIZE];
    trailer[0..4].copy_from_slice(&TRAILER_MAGIC.to_be_bytes());
    trailer[4..8].copy_from_slice(&root_off.to_be_bytes());
    img.extend_from_slice(&trailer);
    img
}

#[test]
fn paqfs_enforces_dmdir_on_read_dir_walk_and_read_at() {
    let img = build_paq_with_empty_file_and_dir();
    let fs = Paqfs::open_image(&img).expect("mount synthetic paqfs");

    let empty_file = fs.walk("empty").expect("walk regular file");
    assert!(
        fs.read_dir(&empty_file).is_err(),
        "read_dir on a regular file must fail with not-a-directory"
    );
    assert!(
        fs.walk("empty/").is_err(),
        "walk with trailing '/' on a regular file must fail"
    );

    let subdir = fs.walk("subdir").expect("walk subdir");
    assert_eq!(fs.walk("subdir/").expect("walk subdir/").name, b"subdir");
    let mut buf = [0u8; 16];
    assert_eq!(
        fs.read_at(&subdir, 0, &mut buf),
        Err("paqfs: is a directory"),
        "read_at on a directory must refuse DMDIR"
    );
}

#[test]
fn fid_shard_count_overflow_and_reclaim_window_rearm() {
    assert_eq!(FidTable::shard_count_for_cpus(1), 4);
    assert_eq!(FidTable::shard_count_for_cpus(1usize << 62), 256);
    assert_eq!(FidTable::shard_count_for_cpus(usize::MAX), 256);

    clear_reclaim_watchers_for_test();
    let table = Arc::new(FidTable::synthetic(Key::from_bytes([0x42; 32]), 1));
    let mut entry = FidEntry::from_words(&[0u64; 7]);
    entry.fid_key = 7;
    let handle = table.alloc(1, entry).expect("alloc fid");

    // Open initial reclaim window expiring at t = 150, then extend/re-arm to t = 620.
    let w1 = open_reclaim_window(&table, 100, 50);
    assert_eq!(w1.deadline_ms(), 150);
    let w2 = open_reclaim_window(&table, 120, 500);
    assert_eq!(w2.deadline_ms(), 620);

    // At t = 200 (past old deadline 150, before active deadline 620), the slot
    // MUST NOT be prematurely swept!
    assert_eq!(poll_reclaims(200), 0, "stale reclaim watcher must not sweep early");
    assert!(
        table.resolve(1, &handle).is_ok(),
        "unreclaimed slot must survive until the re-armed deadline"
    );

    // At t = 620, the active window expires and sweeps the unreclaimed slot.
    assert_eq!(poll_reclaims(620), 1);
    assert!(table.resolve(1, &handle).is_err());
    clear_reclaim_watchers_for_test();
}

#[test]
fn proc_mig_ns_mount_entry_decode_rejects_empty_spec_or_point() {
    // Valid non-empty entry round-trips.
    let ok = NsMountEntry {
        mount_slot: 1,
        flags: 0,
        spec: b"#s/boot".to_vec(),
        mount_point: b"/".to_vec(),
    };
    let mut wire = Vec::new();
    ok.encode(&mut wire).expect("encode valid");
    assert_eq!(NsMountEntry::decode(&wire).expect("decode valid"), ok);

    // Empty spec + empty mount_point (16-byte all-zero header).
    let both_empty = [0u8; 16];
    assert_eq!(
        NsMountEntry::decode(&both_empty),
        Err("proc_mig: empty mount-namespace entry")
    );

    // Non-empty spec ("a") + empty mount_point (spec_len=1, point_len=0).
    let mut empty_point = vec![0u8; 24];
    empty_point[4..8].copy_from_slice(&1u32.to_le_bytes());
    empty_point[16] = b'a';
    assert_eq!(
        NsMountEntry::decode(&empty_point),
        Err("proc_mig: empty mount-namespace entry")
    );
}
