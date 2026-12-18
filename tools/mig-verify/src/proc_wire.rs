//! Canonical `R9DIRTY1` / `R9PSNAP1` codec adapters used by the harness.
//!
//! The `/proc/<pid>` device in `port::proc_mig` owns both encoders.  These
//! adapters decode the bytes the encoder actually produced, so a test that
//! compares a destination image with its source is comparing the same wire
//! records the kernel and `migd` exchange, never an in-memory shortcut.

#![forbid(unsafe_code)]

use migd::sim::SimProcess;
use port::proc_mig::{NsMountEntry, ProcDirtyData, ProcSnapData, ProcSnapThread};
use port::migration_wire::{
    DIRTY_FLAG_CLEARED_ON_READ, DirtyMapHeader, DirtySegmentDesc, MigArch, PROC_SEC_NOSWAP,
    PROC_SEC_PRIVATE, ProcSnapHeader, RoaringContainerHdr, RoaringContainerKind, SEG_FLAG_VENTI_BACKED,
    SnapFdRecord,
};

/// A decoded `/proc/<pid>/dirty` stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedDirty {
    pub header: DirtyMapHeader,
    pub segments: Vec<DirtySegmentDesc>,
    pub dirty_vpages: Vec<u64>,
}

/// A decoded `/proc/<pid>/snap` stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedSnap {
    pub header: ProcSnapHeader,
    pub threads: Vec<ProcSnapThread>,
    pub fds: Vec<SnapFdRecord>,
    pub ns_mounts: Vec<NsMountEntry>,
    pub ns_blob: Vec<u8>,
}

/// Encode one dirty harvest through `port::proc_mig`, then decode the bytes
/// back.  Immutable (`SEG_FLAG_VENTI_BACKED`) pages are never reported by the
/// device and are filtered here before the encoder sees them.
pub fn round_trip_dirty(
    process: &SimProcess,
    round: u32,
    frozen_final: bool,
    dirty_vpages: &[u64],
) -> Result<DecodedDirty, String> {
    let mutable: Vec<u64> = dirty_vpages
        .iter()
        .copied()
        .filter(|vpage| {
            process.segments.iter().any(|segment| {
                segment.seg_flags & SEG_FLAG_VENTI_BACKED == 0
                    && *vpage >= segment.base_page
                    && *vpage < segment.base_page + segment.page_count
            })
        })
        .collect();
    let data = ProcDirtyData {
        arch: process.arch,
        frozen: frozen_final,
        cleared: true,
        generation: round,
        mm_epoch: process.mm_epoch,
        proc_sec_flags: process.sec_flags,
        segments: process.segments.clone(),
        dirty_vpages: mutable,
    };
    let bytes = port::proc_mig::encode_proc_dirty(&data)?;
    let decoded = decode_dirty(&bytes)?;
    if decoded.header.domain != port::migration_wire::DirtyDomain::ProcessMm {
        return Err(String::from("dirty stream is not the process domain"));
    }
    if decoded.header.generation != round {
        return Err(format!(
            "dirty generation is {} where round {round} was requested",
            decoded.header.generation
        ));
    }
    Ok(decoded)
}

/// Decode a canonical `R9DIRTY1` process stream, rejecting trailing bytes.
pub fn decode_dirty(bytes: &[u8]) -> Result<DecodedDirty, String> {
    if bytes.len() < DirtyMapHeader::LEN {
        return Err(String::from("R9DIRTY1 stream is shorter than its header"));
    }
    let header =
        DirtyMapHeader::decode(&bytes[..DirtyMapHeader::LEN]).map_err(|e| format!("{e:?}"))?;

    let seg_end = DirtyMapHeader::LEN
        .checked_add(header.segment_count as usize * DirtySegmentDesc::LEN)
        .ok_or_else(|| String::from("R9DIRTY1 segment table overflows"))?;
    if bytes.len() < seg_end {
        return Err(String::from("R9DIRTY1 stream is shorter than its segment table"));
    }
    let mut segments = Vec::with_capacity(header.segment_count as usize);
    for index in 0..header.segment_count as usize {
        let at = DirtyMapHeader::LEN + index * DirtySegmentDesc::LEN;
        let segment = DirtySegmentDesc::decode(&bytes[at..at + DirtySegmentDesc::LEN])
            .map_err(|e| format!("{e:?}"))?;
        segments.push(segment);
    }

    let end = seg_end
        .checked_add(header.roaring_byte_len as usize)
        .ok_or_else(|| String::from("R9DIRTY1 roaring length overflows"))?;
    if bytes.len() < end {
        return Err(String::from("R9DIRTY1 stream is shorter than its roaring payload"));
    }
    if bytes.len() != end {
        return Err(String::from("R9DIRTY1 stream has trailing bytes"));
    }

    let mut dirty_vpages = Vec::with_capacity(header.dirty_page_count as usize);
    let mut at = seg_end;
    let mut previous_high = None;
    for _ in 0..header.container_count {
        if at + RoaringContainerHdr::LEN > end {
            return Err(String::from("R9DIRTY1 container header is truncated"));
        }
        let container = RoaringContainerHdr::decode(&bytes[at..at + RoaringContainerHdr::LEN])
            .map_err(|e| format!("{e:?}"))?;
        if previous_high.is_some_and(|high| container.high_key <= high) {
            return Err(String::from("R9DIRTY1 containers are not strictly ordered"));
        }
        previous_high = Some(container.high_key);
        at += RoaringContainerHdr::LEN;
        let payload = &bytes[at..at + container.payload_byte_len as usize];
        match container.kind {
            RoaringContainerKind::Array => {
                for low in payload.chunks_exact(2) {
                    let low = u16::from_le_bytes([low[0], low[1]]) as u64;
                    dirty_vpages.push((u64::from(container.high_key) << 16) | low);
                }
            }
            RoaringContainerKind::Bitmap => {
                for (byte_index, byte) in payload.iter().enumerate() {
                    for bit in 0..8 {
                        if byte & (1 << bit) != 0 {
                            let low = (byte_index * 8 + bit) as u64;
                            dirty_vpages.push((u64::from(container.high_key) << 16) | low);
                        }
                    }
                }
            }
            RoaringContainerKind::Run => {
                for pair in payload.chunks_exact(4) {
                    let start = u16::from_le_bytes([pair[0], pair[1]]) as u64;
                    let len = u16::from_le_bytes([pair[2], pair[3]]) as u64;
                    for low in start..=start + len {
                        dirty_vpages.push((u64::from(container.high_key) << 16) | low);
                    }
                }
            }
        }
        let padded = (container.payload_byte_len as usize + 7) & !7;
        at += padded;
    }
    if at != end {
        return Err(String::from("R9DIRTY1 roaring stream length is not canonical"));
    }
    if dirty_vpages.len() as u64 != header.dirty_page_count {
        return Err(String::from("R9DIRTY1 page count disagrees with its Roaring payload"));
    }
    dirty_vpages.sort_unstable();

    Ok(DecodedDirty { header, segments, dirty_vpages })
}

/// Encode a snapshot through `port::proc_mig` and decode the bytes back.
pub fn round_trip_snapshot(
    arch: MigArch,
    pid: u32,
    sec_flags: u32,
    threads: &[(u32, Vec<u8>, Vec<u8>)],
    fds: &[SnapFdRecord],
    ns_mounts: &[NsMountEntry],
) -> Result<DecodedSnap, String> {
    if sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP) != 0 {
        return Err(port::proc_mig::NON_MIGRATABLE.to_string());
    }
    let data = ProcSnapData {
        arch,
        pid,
        sec_flags,
        frozen: true,
        threads: threads
            .iter()
            .map(|(slot, regs, stack)| ProcSnapThread {
                slot: *slot,
                regs: regs.clone(),
                stack: stack.clone(),
            })
            .collect(),
        fds: fds.to_vec(),
        ns_mounts: ns_mounts.to_vec(),
        ext: None,
    };
    let bytes = port::proc_mig::encode_proc_snap(&data)?;
    decode_snapshot(&bytes)
}

/// Decode a canonical `R9PSNAP1` image, rejecting trailing bytes.
pub fn decode_snapshot(bytes: &[u8]) -> Result<DecodedSnap, String> {
    if bytes.len() < ProcSnapHeader::LEN {
        return Err(String::from("R9PSNAP1 stream is shorter than its header"));
    }
    let header = ProcSnapHeader::decode(&bytes[..ProcSnapHeader::LEN])
        .map_err(|e| format!("{e:?}"))?;

    let mut cursor = ProcSnapHeader::LEN;
    let mut threads = Vec::with_capacity(header.thread_count as usize);
    for _ in 0..header.thread_count {
        let thread = ProcSnapThread::decode(&bytes[cursor..])?;
        let wire_len = thread.wire_len();
        cursor = cursor
            .checked_add(wire_len)
            .ok_or_else(|| String::from("R9PSNAP1 thread cursor overflows"))?;
        if cursor > bytes.len() {
            return Err(String::from("R9PSNAP1 thread table is truncated"));
        }
        threads.push(thread);
    }

    let fd_end = cursor
        .checked_add(header.fd_count as usize * SnapFdRecord::LEN)
        .ok_or_else(|| String::from("R9PSNAP1 fd table overflows"))?;
    if fd_end > bytes.len() {
        return Err(String::from("R9PSNAP1 fd table is truncated"));
    }
    let mut fds = Vec::with_capacity(header.fd_count as usize);
    for _ in 0..header.fd_count {
        let record = SnapFdRecord::decode(&bytes[cursor..cursor + SnapFdRecord::LEN])
            .map_err(|e| format!("{e:?}"))?;
        fds.push(record);
        cursor += SnapFdRecord::LEN;
    }

    let ns_start = cursor;
    let mut ns_mounts = Vec::with_capacity(header.ns_mount_count as usize);
    for _ in 0..header.ns_mount_count {
        let mount = NsMountEntry::decode(&bytes[cursor..])?;
        cursor = cursor
            .checked_add(mount.wire_len())
            .ok_or_else(|| String::from("R9PSNAP1 mount cursor overflows"))?;
        if cursor > bytes.len() {
            return Err(String::from("R9PSNAP1 mount table is truncated"));
        }
        ns_mounts.push(mount);
    }
    if cursor != bytes.len() {
        return Err(String::from("R9PSNAP1 stream has trailing bytes"));
    }
    let ns_blob = bytes[ns_start..cursor].to_vec();
    if ns_blob.len() as u32 != header.ns_blob_bytes {
        return Err(String::from("R9PSNAP1 mount blob length disagrees with its header"));
    }

    Ok(DecodedSnap { header, threads, fds, ns_mounts, ns_blob })
}

/// The `ns_mounts` fixture every process migration carries.
pub fn canonical_mounts() -> Vec<NsMountEntry> {
    vec![
        NsMountEntry {
            mount_slot: 0,
            flags: 0,
            spec: b"#s/fossil".to_vec(),
            mount_point: b"/n/fossil".to_vec(),
        },
        NsMountEntry {
            mount_slot: 1,
            flags: 0,
            spec: b"#s/venti".to_vec(),
            mount_point: b"/n/venti".to_vec(),
        },
    ]
}

/// The frozen thread images the multi-threaded fixture migrates.
pub fn canonical_threads() -> Vec<(u32, Vec<u8>, Vec<u8>)> {
    (1u32..=2)
        .map(|tid| {
            let mut regs = vec![0u8; 64];
            for (index, byte) in regs.iter_mut().enumerate() {
                *byte = (tid as u8).wrapping_mul(17).wrapping_add(index as u8);
            }
            let mut stack = vec![0u8; 512];
            for (index, byte) in stack.iter_mut().enumerate() {
                *byte = (tid as u8)
                    .wrapping_mul(31)
                    .wrapping_add((index % 251) as u8);
            }
            (tid, regs, stack)
        })
        .collect()
}

/// The `DIRTY_FLAG_CLEARED_ON_READ` bit the canonical harvest carries.
pub const CLEARED: u16 = DIRTY_FLAG_CLEARED_ON_READ;

#[cfg(test)]
mod tests {
    use super::*;
    use port::migration_wire::{DIRTY_FLAG_CLEARED_ON_READ, MigArch};

    #[test]
    fn the_dirty_stream_reports_only_mapped_mutable_pages() {
        let process = SimProcess::new(7, MigArch::X86_64, 32);
        // Text (0..4) is immutable, 4..16 and 48..56 are unmapped gaps.
        let dirty = round_trip_dirty(&process, 3, false, &[0, 1, 2, 3, 4, 16, 17, 48]).unwrap();
        assert_eq!(dirty.header.domain, port::migration_wire::DirtyDomain::ProcessMm);
        assert_eq!(dirty.header.generation, 3);
        assert_eq!(dirty.header.flags & DIRTY_FLAG_CLEARED_ON_READ, DIRTY_FLAG_CLEARED_ON_READ);
        assert_eq!(dirty.dirty_vpages, vec![16, 17]);
        assert_eq!(dirty.header.dirty_page_count, 2);
        assert_eq!(dirty.segments, process.segments);
    }

    #[test]
    fn the_snapshot_round_trips_threads_fds_and_mounts() {
        let threads = canonical_threads();
        let decoded =
            round_trip_snapshot(MigArch::X86_64, 7, 0, &threads, &[], &canonical_mounts())
                .expect("snapshot encodes");
        assert_eq!(decoded.header.thread_count, 2);
        assert_eq!(decoded.header.fd_count, 0);
        assert_eq!(decoded.header.ns_mount_count, 2);
        assert_eq!(decoded.ns_mounts, canonical_mounts());
        for (index, (slot, regs, stack)) in threads.iter().enumerate() {
            assert_eq!(decoded.threads[index].slot, *slot);
            assert_eq!(decoded.threads[index].regs, *regs);
            assert_eq!(decoded.threads[index].stack, *stack);
        }
    }

    #[test]
    fn a_private_process_never_encodes_a_snapshot() {
        let threads = canonical_threads();
        let error = round_trip_snapshot(
            MigArch::X86_64,
            7,
            PROC_SEC_PRIVATE | PROC_SEC_NOSWAP,
            &threads,
            &[],
            &canonical_mounts(),
        )
        .unwrap_err();
        assert_eq!(error, port::proc_mig::NON_MIGRATABLE);
    }
}
