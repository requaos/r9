//! Host pins for `port::migration_wire`: exact layouts, canonical zero padding
//! and every adversarial boundary the Phase M.2 plan names.

use crypto::mac::blake3_keyed;
use port::fid::{StatefulHandle, StatelessCap, VolatilityClass};
use port::migration_wire::*;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn handle() -> StatefulHandle {
    StatefulHandle { slot_idx: 0x0102, r#gen: 1, shard_id: 3, flags: 0, epoch: 4 }
}

fn cap() -> StatelessCap {
    StatelessCap {
        qid_path: 0x1122_3344_5566_7788,
        qid_vers: 9,
        qid_type: 0x80,
        mode: 2,
        epoch: 3,
        authority_id: 0xAABB_CCDD,
        mac_tag: [0x5A; 16],
    }
}

fn dirty_map() -> DirtyMapHeader {
    DirtyMapHeader {
        arch: MigArch::Aarch64,
        domain: DirtyDomain::ProcessMm,
        flags: DIRTY_FLAG_FROZEN_FINAL | DIRTY_FLAG_HAS_SHARED_SEG,
        generation: 0x1122_3344,
        roaring_byte_len: 24,
        dirty_page_count: 0x1234,
        proc_sec_flags: PROC_SEC_RFCKEY,
        segment_count: 2,
        container_count: 3,
        mm_epoch: 0x0102_0304_0506_0708,
    }
}

fn dirty_segment() -> DirtySegmentDesc {
    DirtySegmentDesc {
        base_page: 0x1000,
        page_count: 0x20,
        seg_flags: SEG_FLAG_READ | SEG_FLAG_EXEC | SEG_FLAG_VENTI_BACKED,
        volatility: VolatilityClass::Immutable,
        backing_score: [0x5A; 32],
    }
}

fn roaring_array() -> RoaringContainerHdr {
    RoaringContainerHdr {
        high_key: 7,
        kind: RoaringContainerKind::Array,
        cardinality_minus_one: 2,
        payload_byte_len: 6,
    }
}

fn proc_snap() -> ProcSnapHeader {
    ProcSnapHeader {
        arch: MigArch::Aarch64,
        proc_sec_flags: PROC_SEC_RFCKEY | PROC_SEC_RFNOLEGACY,
        pid: 1234,
        thread_count: 2,
        fd_count: 3,
        ns_mount_count: 1,
        ureg_blob_bytes: 64,
        ns_blob_bytes: 128,
    }
}

fn fd_stateful() -> SnapFdRecord {
    SnapFdRecord {
        fd: 7,
        open_mode: 2,
        mount_slot: 1,
        offset: 0x2000,
        payload: SnapFdPayload::Stateful {
            handle: handle(),
            lease_generation: 9,
            volatility: VolatilityClass::Leased,
            chan_untrusted_wire: true,
        },
    }
}

fn fd_stateless() -> SnapFdRecord {
    SnapFdRecord {
        fd: 8,
        open_mode: 1,
        mount_slot: 2,
        offset: 0x40,
        payload: SnapFdPayload::Stateless { cap: cap() },
    }
}

fn fd_local() -> SnapFdRecord {
    SnapFdRecord {
        fd: 9,
        open_mode: 0,
        mount_slot: 0,
        offset: 0,
        payload: SnapFdPayload::LocalSynthetic { dev_letter: b'c', sub_kind: 1 },
    }
}

fn gpu_state() -> GpuStateHeader {
    GpuStateHeader {
        ctx_id: 3,
        capset_id: VIRTIO_GPU_CAPSET_VENUS,
        virtio_feature_mask: 0x0000_0001_0000_0002,
        next_fence_id: 1,
        resource_count: 2,
        replay_shm_seg_idx: 0,
    }
}

fn gpu_resource() -> GpuResourceDesc {
    GpuResourceDesc {
        res_id: 1,
        blob_mem_type: 1,
        flags: GRES_FLAG_BLOB | GRES_FLAG_VENTI_SCORE | GRES_FLAG_RIO_SURFACE,
        byte_size: 8192,
        blob_id: 0x99,
        wsys_surface_id: 5,
        venti_score: [0x11; 32],
    }
}

fn venus_header() -> VenusReplayHeader {
    VenusReplayHeader { record_count: 2, payload_byte_len: 16, head_seq: 1, tail_seq: 2 }
}

fn venus_record() -> VenusReplayRecordHdr {
    VenusReplayRecordHdr {
        cmd_kind: VenusCmdKind::CreateShaderModuleSpv,
        object_handle_id: 0x1234,
        venus_pkt_len: 32,
    }
}

fn vm_header(arch: MigArch) -> VmStateHeader {
    VmStateHeader {
        arch,
        vcpu_count: 2,
        irqchip_kind: match arch {
            MigArch::X86_64 => IRQCHIP_X86_LAPIC_IOAPIC,
            MigArch::Aarch64 => IRQCHIP_AARCH64_VGICV3,
        },
        guest_ram_pages: 1024,
        tsc_or_cntvoff: 0xABCD,
        vcpu_blob_bytes: 64,
        irqchip_blob_bytes: 32,
    }
}

const PROOF_KEY: [u8; 32] = [0x42; 32];

fn treclaim() -> TreclaimBatchHdr {
    let mut hdr = TreclaimBatchHdr {
        flags: RECLAIM_FLAG_LIVE_SWAP | RECLAIM_FLAG_ATOMIC_2PL,
        entry_count: 2,
        batch_nonce: 0xDEAD_BEEF_CAFE_F00D,
        src_node_id: [1; 16],
        dst_node_id: [2; 16],
        handoff_proof: [0; 32],
    };
    hdr.handoff_proof = hdr.compute_handoff_proof(&PROOF_KEY);
    hdr
}

fn reclaim_entry() -> ReclaimSwapEntry {
    ReclaimSwapEntry {
        fgrp_fd: 4,
        volatility: VolatilityClass::Volatile,
        requested_lease_mode: 2,
        handle: handle(),
        expected_lease_gen: 5,
    }
}

fn rreclaim() -> RreclaimBatchHdr {
    RreclaimBatchHdr {
        status: RECLAIM_STATUS_ABORTED_CRL,
        committed_count: 2,
        first_failed_idx: 1,
        server_epoch: 3,
        batch_nonce: 0x0102_0304_0506_0708,
    }
}

fn swap_result() -> ReclaimSwapResult {
    ReclaimSwapResult {
        fgrp_fd: 4,
        granted_lease_mode: 1,
        active_handle: handle(),
        inherited_lease_gen: 5,
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn encoded<T>(
    value: &T,
    len: usize,
    encode: fn(&T, &mut [u8]) -> Result<usize, MigWireError>,
) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    assert_eq!(encode(value, &mut buf), Ok(len));
    buf
}

fn expect_nonzero_reserved_at<T: std::fmt::Debug + PartialEq>(
    valid: &[u8],
    off: usize,
    decode: fn(&[u8]) -> Result<T, MigWireError>,
) {
    let mut buf = valid.to_vec();
    assert_eq!(buf[off], 0, "fixture byte {off} must start zero");
    buf[off] = 1;
    assert_eq!(decode(&buf), Err(MigWireError::NonZeroReserved), "reserved offset {off}");
}

fn expect_bad_magic<T: std::fmt::Debug + PartialEq>(
    valid: &[u8],
    decode: fn(&[u8]) -> Result<T, MigWireError>,
) {
    let mut buf = valid.to_vec();
    buf[0] ^= 0xFF;
    assert_eq!(decode(&buf), Err(MigWireError::BadMagic));
}

fn expect_truncated<T: std::fmt::Debug + PartialEq>(
    valid: &[u8],
    len: usize,
    decode: fn(&[u8]) -> Result<T, MigWireError>,
) {
    assert_eq!(
        decode(&valid[..len - 1]),
        Err(MigWireError::BufferTooSmall { needed: len, got: len - 1 })
    );
}

fn roundtrip<T: std::fmt::Debug + PartialEq + Copy>(
    value: T,
    len: usize,
    encode: fn(&T, &mut [u8]) -> Result<usize, MigWireError>,
    decode: fn(&[u8]) -> Result<T, MigWireError>,
) {
    let buf = encoded(&value, len, encode);
    assert_eq!(decode(&buf), Ok(value));
    let again = encoded(&value, len, encode);
    assert_eq!(buf, again, "encode is idempotent");
}

// ---------------------------------------------------------------------------
// Exact lengths, offsets and all-14 roundtrips
// ---------------------------------------------------------------------------

#[test]
fn mig_wire_exact_lengths_are_pinned() {
    assert_eq!(DirtyMapHeader::LEN, 64);
    assert_eq!(DirtySegmentDesc::LEN, 64);
    assert_eq!(RoaringContainerHdr::LEN, 16);
    assert_eq!(ProcSnapHeader::LEN, 64);
    assert_eq!(SnapFdRecord::LEN, 64);
    assert_eq!(GpuStateHeader::LEN, 64);
    assert_eq!(GpuResourceDesc::LEN, 64);
    assert_eq!(VenusReplayHeader::LEN, 64);
    assert_eq!(VenusReplayRecordHdr::LEN, 16);
    assert_eq!(VmStateHeader::LEN, 64);
    assert_eq!(TreclaimBatchHdr::LEN, 96);
    assert_eq!(ReclaimSwapEntry::LEN, 24);
    assert_eq!(RreclaimBatchHdr::LEN, 64);
    assert_eq!(ReclaimSwapResult::LEN, 24);
    assert_eq!(HANDOFF_PROOF_LEN, 32);
    assert_eq!(TreclaimBatchHdr::PROOF_INPUT_LEN, 40);
}

#[test]
fn mig_wire_all_14_records_roundtrip_bit_exact() {
    roundtrip(dirty_map(), 64, DirtyMapHeader::encode, DirtyMapHeader::decode);
    roundtrip(dirty_segment(), 64, DirtySegmentDesc::encode, DirtySegmentDesc::decode);
    roundtrip(roaring_array(), 16, RoaringContainerHdr::encode, RoaringContainerHdr::decode);
    roundtrip(proc_snap(), 64, ProcSnapHeader::encode, ProcSnapHeader::decode);
    roundtrip(fd_stateful(), 64, SnapFdRecord::encode, SnapFdRecord::decode);
    roundtrip(fd_stateless(), 64, SnapFdRecord::encode, SnapFdRecord::decode);
    roundtrip(fd_local(), 64, SnapFdRecord::encode, SnapFdRecord::decode);
    roundtrip(gpu_state(), 64, GpuStateHeader::encode, GpuStateHeader::decode);
    roundtrip(gpu_resource(), 64, GpuResourceDesc::encode, GpuResourceDesc::decode);
    roundtrip(venus_header(), 64, VenusReplayHeader::encode, VenusReplayHeader::decode);
    roundtrip(venus_record(), 16, VenusReplayRecordHdr::encode, VenusReplayRecordHdr::decode);
    roundtrip(vm_header(MigArch::X86_64), 64, VmStateHeader::encode, VmStateHeader::decode);
    roundtrip(vm_header(MigArch::Aarch64), 64, VmStateHeader::encode, VmStateHeader::decode);
    roundtrip(treclaim(), 96, TreclaimBatchHdr::encode, TreclaimBatchHdr::decode);
    roundtrip(reclaim_entry(), 24, ReclaimSwapEntry::encode, ReclaimSwapEntry::decode);
    roundtrip(rreclaim(), 64, RreclaimBatchHdr::encode, RreclaimBatchHdr::decode);
    roundtrip(swap_result(), 24, ReclaimSwapResult::encode, ReclaimSwapResult::decode);
}

#[test]
fn mig_wire_dirty_header_hand_vector() {
    // Written by hand from the plan's offset list, never from the encoder.
    let expected: Vec<u8> = [
        b"R9DIRTY1".as_slice(),
        &[0x01, 0x00],                                     // version
        &[0x02, 0x00],                                     // arch = aarch64
        &[0x01],                                           // domain = ProcessMm
        &[0x00],                                           // reserved
        &[0x05, 0x00],                                     // flags
        &[0x44, 0x33, 0x22, 0x11],                         // generation
        &[0x18, 0x00, 0x00, 0x00],                         // roaring_byte_len = 24
        &[0x34, 0x12, 0, 0, 0, 0, 0, 0],                   // dirty_page_count
        &[0x02, 0x00, 0x00, 0x00],                         // proc_sec_flags
        &[0x02, 0x00],                                     // segment_count
        &[0x03, 0x00],                                     // container_count
        &[0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01], // mm_epoch
        &[0u8; 16],                                        // reserved
    ]
    .concat();
    assert_eq!(expected.len(), 64);

    let hdr = dirty_map();
    let mut out = [0u8; 64];
    assert_eq!(hdr.encode(&mut out), Ok(64));
    assert_eq!(out.as_slice(), expected.as_slice());
    assert_eq!(DirtyMapHeader::decode(&out), Ok(hdr));
}

#[test]
fn mig_wire_reexports_shared_vocabulary() {
    assert_eq!(EXT_OBINARY, port::chan::EXT_OBINARY);
    assert_eq!(EXT_QID_VOLATILITY, port::chan::EXT_QID_VOLATILITY);
    assert_eq!(TRECLAIM, 136);
    assert_eq!(RRECLAIM, 137);
    assert_eq!(VIRTIO_GPU_CAPSET_VENUS, 4);
    assert_eq!(VolatilityClass::Immutable.as_byte(), 0x20);
    assert_eq!(VolatilityClass::Leased.as_byte(), 0x40);
    assert_eq!(VolatilityClass::Volatile.as_byte(), 0x80);
}

// ---------------------------------------------------------------------------
// Canonical zero padding
// ---------------------------------------------------------------------------

#[test]
fn mig_wire_rejects_nonzero_reserved_padding_on_every_struct() {
    let dirty = encoded(&dirty_map(), 64, DirtyMapHeader::encode);
    expect_nonzero_reserved_at(&dirty, 13, DirtyMapHeader::decode);
    for off in 48..64 {
        expect_nonzero_reserved_at(&dirty, off, DirtyMapHeader::decode);
    }

    let seg = encoded(&dirty_segment(), 64, DirtySegmentDesc::encode);
    for off in 19..32 {
        expect_nonzero_reserved_at(&seg, off, DirtySegmentDesc::decode);
    }

    let roaring = encoded(&roaring_array(), 16, RoaringContainerHdr::encode);
    expect_nonzero_reserved_at(&roaring, 5, RoaringContainerHdr::decode);
    for off in 12..16 {
        expect_nonzero_reserved_at(&roaring, off, RoaringContainerHdr::decode);
    }

    let snap = encoded(&proc_snap(), 64, ProcSnapHeader::encode);
    for off in (8..10).chain(22..28).chain(48..64) {
        expect_nonzero_reserved_at(&snap, off, ProcSnapHeader::decode);
    }

    // 62..64 is the mount slot's high half (wire v2), not reserved.
    let stateful = encoded(&fd_stateful(), 64, SnapFdRecord::encode);
    for off in 34..62 {
        expect_nonzero_reserved_at(&stateful, off, SnapFdRecord::decode);
    }
    let stateless = encoded(&fd_stateless(), 64, SnapFdRecord::encode);
    for off in 52..62 {
        expect_nonzero_reserved_at(&stateless, off, SnapFdRecord::decode);
    }
    let local = encoded(&fd_local(), 64, SnapFdRecord::encode);
    for off in 18..62 {
        expect_nonzero_reserved_at(&local, off, SnapFdRecord::decode);
    }

    let gpu = encoded(&gpu_state(), 64, GpuStateHeader::encode);
    for off in 40..64 {
        expect_nonzero_reserved_at(&gpu, off, GpuStateHeader::decode);
    }
    let res = encoded(&gpu_resource(), 64, GpuResourceDesc::encode);
    for off in 28..32 {
        expect_nonzero_reserved_at(&res, off, GpuResourceDesc::decode);
    }

    let venus = encoded(&venus_header(), 64, VenusReplayHeader::encode);
    for off in 10..16 {
        expect_nonzero_reserved_at(&venus, off, VenusReplayHeader::decode);
    }
    for off in 40..64 {
        expect_nonzero_reserved_at(&venus, off, VenusReplayHeader::decode);
    }
    let rec = encoded(&venus_record(), 16, VenusReplayRecordHdr::encode);
    for off in 2..4 {
        expect_nonzero_reserved_at(&rec, off, VenusReplayRecordHdr::decode);
    }

    let vm = encoded(&vm_header(MigArch::Aarch64), 64, VmStateHeader::encode);
    for off in 40..64 {
        expect_nonzero_reserved_at(&vm, off, VmStateHeader::decode);
    }

    let treclaim = encoded(&treclaim(), 96, TreclaimBatchHdr::encode);
    for off in 14..16 {
        expect_nonzero_reserved_at(&treclaim, off, TreclaimBatchHdr::decode);
    }
    for off in 24..32 {
        expect_nonzero_reserved_at(&treclaim, off, TreclaimBatchHdr::decode);
    }
    let entry = encoded(&reclaim_entry(), 24, ReclaimSwapEntry::encode);
    for off in 6..8 {
        expect_nonzero_reserved_at(&entry, off, ReclaimSwapEntry::decode);
    }
    let rreclaim = encoded(&rreclaim(), 64, RreclaimBatchHdr::encode);
    for off in 18..24 {
        expect_nonzero_reserved_at(&rreclaim, off, RreclaimBatchHdr::decode);
    }
    for off in 32..64 {
        expect_nonzero_reserved_at(&rreclaim, off, RreclaimBatchHdr::decode);
    }
    let result = encoded(&swap_result(), 24, ReclaimSwapResult::encode);
    for off in 5..8 {
        expect_nonzero_reserved_at(&result, off, ReclaimSwapResult::decode);
    }
}

#[test]
fn mig_wire_snap_fd_boolean_byte_is_not_a_covert_channel() {
    let mut buf = encoded(&fd_stateful(), 64, SnapFdRecord::encode);
    buf[33] = 2;
    assert_eq!(SnapFdRecord::decode(&buf), Err(MigWireError::NonZeroReserved));
}

// ---------------------------------------------------------------------------
// Magic, version and truncation
// ---------------------------------------------------------------------------

#[test]
fn mig_wire_rejects_bad_magic_on_every_header() {
    expect_bad_magic(&encoded(&dirty_map(), 64, DirtyMapHeader::encode), DirtyMapHeader::decode);
    expect_bad_magic(&encoded(&proc_snap(), 64, ProcSnapHeader::encode), ProcSnapHeader::decode);
    expect_bad_magic(&encoded(&gpu_state(), 64, GpuStateHeader::encode), GpuStateHeader::decode);
    expect_bad_magic(
        &encoded(&venus_header(), 64, VenusReplayHeader::encode),
        VenusReplayHeader::decode,
    );
    expect_bad_magic(
        &encoded(&vm_header(MigArch::X86_64), 64, VmStateHeader::encode),
        VmStateHeader::decode,
    );
    expect_bad_magic(&encoded(&treclaim(), 96, TreclaimBatchHdr::encode), TreclaimBatchHdr::decode);
    expect_bad_magic(&encoded(&rreclaim(), 64, RreclaimBatchHdr::encode), RreclaimBatchHdr::decode);
}

#[test]
fn mig_wire_rejects_unsupported_versions() {
    let mut buf = encoded(&dirty_map(), 64, DirtyMapHeader::encode);
    buf[8..10].copy_from_slice(&2u16.to_le_bytes());
    assert_eq!(DirtyMapHeader::decode(&buf), Err(MigWireError::UnsupportedVersion(2)));

    let mut buf = encoded(&treclaim(), 96, TreclaimBatchHdr::encode);
    buf[8..10].copy_from_slice(&0u16.to_le_bytes());
    assert_eq!(TreclaimBatchHdr::decode(&buf), Err(MigWireError::UnsupportedVersion(0)));
}

#[test]
fn mig_wire_rejects_truncated_buffers_on_every_struct() {
    expect_truncated(
        &encoded(&dirty_map(), 64, DirtyMapHeader::encode),
        64,
        DirtyMapHeader::decode,
    );
    expect_truncated(
        &encoded(&dirty_segment(), 64, DirtySegmentDesc::encode),
        64,
        DirtySegmentDesc::decode,
    );
    expect_truncated(
        &encoded(&roaring_array(), 16, RoaringContainerHdr::encode),
        16,
        RoaringContainerHdr::decode,
    );
    expect_truncated(
        &encoded(&proc_snap(), 64, ProcSnapHeader::encode),
        64,
        ProcSnapHeader::decode,
    );
    expect_truncated(&encoded(&fd_stateful(), 64, SnapFdRecord::encode), 64, SnapFdRecord::decode);
    expect_truncated(
        &encoded(&gpu_state(), 64, GpuStateHeader::encode),
        64,
        GpuStateHeader::decode,
    );
    expect_truncated(
        &encoded(&gpu_resource(), 64, GpuResourceDesc::encode),
        64,
        GpuResourceDesc::decode,
    );
    expect_truncated(
        &encoded(&venus_header(), 64, VenusReplayHeader::encode),
        64,
        VenusReplayHeader::decode,
    );
    expect_truncated(
        &encoded(&venus_record(), 16, VenusReplayRecordHdr::encode),
        16,
        VenusReplayRecordHdr::decode,
    );
    expect_truncated(
        &encoded(&vm_header(MigArch::X86_64), 64, VmStateHeader::encode),
        64,
        VmStateHeader::decode,
    );
    expect_truncated(
        &encoded(&treclaim(), 96, TreclaimBatchHdr::encode),
        96,
        TreclaimBatchHdr::decode,
    );
    expect_truncated(
        &encoded(&reclaim_entry(), 24, ReclaimSwapEntry::encode),
        24,
        ReclaimSwapEntry::decode,
    );
    expect_truncated(
        &encoded(&rreclaim(), 64, RreclaimBatchHdr::encode),
        64,
        RreclaimBatchHdr::decode,
    );
    expect_truncated(
        &encoded(&swap_result(), 24, ReclaimSwapResult::encode),
        24,
        ReclaimSwapResult::decode,
    );
}

#[test]
fn mig_wire_encode_refuses_short_output() {
    let mut tiny = [0u8; 63];
    assert_eq!(
        dirty_map().encode(&mut tiny),
        Err(MigWireError::BufferTooSmall { needed: 64, got: 63 })
    );
    let mut tiny = [0u8; 15];
    assert_eq!(
        venus_record().encode(&mut tiny),
        Err(MigWireError::BufferTooSmall { needed: 16, got: 15 })
    );
}

// ---------------------------------------------------------------------------
// Dirty maps
// ---------------------------------------------------------------------------

#[test]
fn mig_wire_rejects_unsupported_arch_ids() {
    for arch in [0u16, 3, 0xFFFF] {
        let mut buf = encoded(&dirty_map(), 64, DirtyMapHeader::encode);
        buf[10..12].copy_from_slice(&arch.to_le_bytes());
        assert_eq!(DirtyMapHeader::decode(&buf), Err(MigWireError::UnsupportedArch(arch)));

        let mut buf = encoded(&vm_header(MigArch::X86_64), 64, VmStateHeader::encode);
        buf[10..12].copy_from_slice(&arch.to_le_bytes());
        assert_eq!(VmStateHeader::decode(&buf), Err(MigWireError::UnsupportedArch(arch)));
    }
    assert_eq!(MigArch::from_u16(1), Ok(MigArch::X86_64));
    assert_eq!(MigArch::from_u16(2), Ok(MigArch::Aarch64));
}

#[test]
fn mig_wire_rejects_invalid_dirty_domains() {
    for domain in [0u8, 3, 0xFF] {
        let mut buf = encoded(&dirty_map(), 64, DirtyMapHeader::encode);
        buf[12] = domain;
        assert_eq!(DirtyMapHeader::decode(&buf), Err(MigWireError::InvalidDomain(domain)));
    }
    assert_eq!(DirtyDomain::from_u8(1), Ok(DirtyDomain::ProcessMm));
    assert_eq!(DirtyDomain::from_u8(2), Ok(DirtyDomain::VmGuestPhys));
}

#[test]
fn mig_wire_dirty_map_enforces_counts_flags_and_alignment() {
    let mut hdr = dirty_map();
    hdr.segment_count = MAX_DIRTY_SEGMENTS + 1;
    assert_eq!(
        hdr.validate(),
        Err(MigWireError::CountExceedsCeiling { count: 257, max: MAX_DIRTY_SEGMENTS as u32 })
    );

    let mut hdr = dirty_map();
    hdr.roaring_byte_len = 7;
    assert_eq!(hdr.validate(), Err(MigWireError::UnalignedLength(7)));

    let mut hdr = dirty_map();
    hdr.roaring_byte_len = MAX_ROARING_STREAM_BYTES + 8;
    assert_eq!(
        hdr.validate(),
        Err(MigWireError::CountExceedsCeiling {
            count: MAX_ROARING_STREAM_BYTES + 8,
            max: MAX_ROARING_STREAM_BYTES,
        })
    );

    let mut hdr = dirty_map();
    hdr.flags = 0x0008;
    assert_eq_unknown_flags(hdr.validate(), 8);

    let mut hdr = dirty_map();
    hdr.proc_sec_flags |= 1 << 4;
    assert_eq!(hdr.validate(), Err(MigWireError::UnknownFlags(hdr.proc_sec_flags)));

    assert_eq!(dirty_map().validate(), Ok(()));
}

fn assert_eq_unknown_flags(result: Result<(), MigWireError>, flags: u32) {
    assert_eq!(result, Err(MigWireError::UnknownFlags(flags)));
}

#[test]
fn mig_wire_blocks_private_and_noswap_factotum_processes() {
    for flags in [PROC_SEC_PRIVATE, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE | PROC_SEC_NOSWAP] {
        let mut hdr = dirty_map();
        hdr.proc_sec_flags = flags;
        assert_eq!(hdr.validate(), Err(MigWireError::NonMigratablePrivateProcess));

        let mut snap = proc_snap();
        snap.proc_sec_flags = flags;
        assert_eq!(snap.validate(), Err(MigWireError::NonMigratablePrivateProcess));

        let mut buf = encoded(&dirty_map(), 64, DirtyMapHeader::encode);
        buf[32..36].copy_from_slice(&flags.to_le_bytes());
        assert_eq!(DirtyMapHeader::decode(&buf), Err(MigWireError::NonMigratablePrivateProcess));
    }
}

#[test]
fn mig_wire_enforces_venti_score_iff_immutable_flag_set() {
    let mut seg = dirty_segment();
    seg.backing_score = [0; 32];
    assert_eq!(seg.validate(), Err(MigWireError::MissingVentiScore));

    let mut seg = dirty_segment();
    seg.volatility = VolatilityClass::Leased;
    assert_eq!(seg.validate(), Err(MigWireError::MissingVentiScore));

    let mut seg = dirty_segment();
    seg.volatility = VolatilityClass::Volatile;
    assert_eq!(seg.validate(), Err(MigWireError::MissingVentiScore));

    let mut seg = dirty_segment();
    seg.seg_flags = SEG_FLAG_READ;
    assert_eq!(seg.validate(), Err(MigWireError::UnexpectedVentiScore));

    let mut buf = encoded(&dirty_segment(), 64, DirtySegmentDesc::encode);
    buf[32..64].fill(0);
    assert_eq!(DirtySegmentDesc::decode(&buf), Err(MigWireError::MissingVentiScore));
}

#[test]
fn mig_wire_dirty_segment_enforces_unknown_flags_and_ranges() {
    let mut seg = dirty_segment();
    seg.seg_flags |= 0x20;
    assert_eq!(
        seg.validate(),
        Err(MigWireError::UnknownFlags(
            (0x20 | SEG_FLAG_READ | SEG_FLAG_EXEC | SEG_FLAG_VENTI_BACKED) as u32
        ))
    );

    let mut seg = dirty_segment();
    seg.page_count = 0;
    assert_eq!(seg.validate(), Err(MigWireError::EmptyDirtySegment));

    let mut seg = dirty_segment();
    seg.base_page = u64::MAX;
    seg.page_count = 1;
    assert_eq!(seg.validate(), Err(MigWireError::CountExceedsCeiling { count: u32::MAX, max: 0 }));

    let mut buf = encoded(&dirty_segment(), 64, DirtySegmentDesc::encode);
    buf[18] = 0;
    assert!(matches!(DirtySegmentDesc::decode(&buf), Err(MigWireError::Wire(_))));
}

#[test]
fn mig_wire_rejects_overlapping_dirty_segments() {
    let mut a = dirty_segment();
    a.backing_score = [0; 32];
    a.seg_flags = SEG_FLAG_READ;
    a.volatility = VolatilityClass::Volatile;
    a.base_page = 10;
    a.page_count = 5;

    let mut b = a;
    b.base_page = 14;
    b.page_count = 2;
    assert_eq!(validate_dirty_segment_set(&[a, b]), Err(MigWireError::OverlappingSegments));

    let mut adjacent = b;
    adjacent.base_page = 15;
    assert_eq!(validate_dirty_segment_set(&[a, adjacent]), Ok(()));
    assert_eq!(DirtySegmentDesc::validate_set(&[a, adjacent]), Ok(()));

    let mut unordered = a;
    unordered.base_page = 0;
    assert_eq!(validate_dirty_segment_set(&[b, unordered]), Err(MigWireError::OverlappingSegments));

    let many: Vec<DirtySegmentDesc> = (0..257)
        .map(|i| {
            let mut seg = a;
            seg.base_page = i * 8;
            seg.page_count = 1;
            seg
        })
        .collect();
    assert_eq!(
        validate_dirty_segment_set(&many),
        Err(MigWireError::CountExceedsCeiling { count: 257, max: 256 })
    );
}

// ---------------------------------------------------------------------------
// Roaring containers
// ---------------------------------------------------------------------------

#[test]
fn mig_wire_roaring_container_validates_array_bitmap_run_bounds() {
    let array_max = RoaringContainerHdr {
        high_key: 0,
        kind: RoaringContainerKind::Array,
        cardinality_minus_one: 4095,
        payload_byte_len: 8192,
    };
    assert_eq!(array_max.validate(), Ok(()));

    let array_over =
        RoaringContainerHdr { cardinality_minus_one: 4096, payload_byte_len: 8194, ..array_max };
    assert_eq!(array_over.validate(), Err(MigWireError::InvalidRoaringContainer));

    let bitmap = RoaringContainerHdr {
        high_key: 0,
        kind: RoaringContainerKind::Bitmap,
        cardinality_minus_one: 4096,
        payload_byte_len: 8192,
    };
    assert_eq!(bitmap.validate(), Ok(()));

    let bitmap_short = RoaringContainerHdr { payload_byte_len: 8184, ..bitmap };
    assert_eq!(bitmap_short.validate(), Err(MigWireError::InvalidRoaringContainer));

    let bitmap_low_card = RoaringContainerHdr { cardinality_minus_one: 4095, ..bitmap };
    assert_eq!(bitmap_low_card.validate(), Err(MigWireError::InvalidRoaringContainer));

    let run = RoaringContainerHdr {
        high_key: 0,
        kind: RoaringContainerKind::Run,
        cardinality_minus_one: 2047,
        payload_byte_len: 8192,
    };
    assert_eq!(run.validate(), Ok(()));

    let run_empty = RoaringContainerHdr { payload_byte_len: 0, ..run };
    assert_eq!(run_empty.validate(), Err(MigWireError::InvalidRoaringContainer));

    let run_unaligned = RoaringContainerHdr { payload_byte_len: 6, ..run };
    assert_eq!(run_unaligned.validate(), Err(MigWireError::InvalidRoaringContainer));

    let run_too_many = RoaringContainerHdr { cardinality_minus_one: 2046, ..run };
    assert_eq!(run_too_many.validate(), Err(MigWireError::InvalidRoaringContainer));

    assert_eq!(roaring_array().padded_record_len(), Ok(24));
    assert_eq!(bitmap.padded_record_len(), Ok(16 + 8192));

    let mut buf = encoded(&roaring_array(), 16, RoaringContainerHdr::encode);
    buf[4] = 0;
    assert_eq!(RoaringContainerHdr::decode(&buf), Err(MigWireError::InvalidRoaringContainer));
    buf[4] = 4;
    assert_eq!(RoaringContainerHdr::decode(&buf), Err(MigWireError::InvalidRoaringContainer));
}

// ---------------------------------------------------------------------------
// Process snapshots
// ---------------------------------------------------------------------------

#[test]
fn mig_wire_proc_snap_enforces_counts_and_alignments() {
    let mut hdr = proc_snap();
    hdr.thread_count = 0;
    assert_eq!(hdr.validate(), Err(MigWireError::CountExceedsCeiling { count: 0, max: 256 }));

    let mut hdr = proc_snap();
    hdr.thread_count = 257;
    assert_eq!(hdr.validate(), Err(MigWireError::CountExceedsCeiling { count: 257, max: 256 }));

    let mut hdr = proc_snap();
    hdr.fd_count = 4097;
    assert_eq!(hdr.validate(), Err(MigWireError::CountExceedsCeiling { count: 4097, max: 4096 }));

    let mut hdr = proc_snap();
    hdr.ns_mount_count = 8193;
    assert_eq!(hdr.validate(), Err(MigWireError::CountExceedsCeiling { count: 8193, max: 8192 }));

    let mut hdr = proc_snap();
    hdr.ureg_blob_bytes = 7;
    assert_eq!(hdr.validate(), Err(MigWireError::UnalignedLength(7)));

    let mut hdr = proc_snap();
    hdr.ns_blob_bytes = 7;
    assert_eq!(hdr.validate(), Err(MigWireError::UnalignedLength(7)));

    let mut hdr = proc_snap();
    hdr.proc_sec_flags |= 1 << 4;
    assert_eq!(hdr.validate(), Err(MigWireError::UnknownFlags(hdr.proc_sec_flags)));
}

/// Canonical identity-bearing snapshot header: reserved-zero version bytes,
/// u32 fd/mount counts, mandatory trailing identity length, and rejection of
/// every old `R9PSNAP1` v1/v2/v3 header and malformed reserved/length fields.
#[test]
fn mig_wire_proc_snap_identity_header_is_canonical_and_rejects_legacy_versions() {
    assert_eq!(PSNAP_IDENTITY_MAGIC, *b"R9PSNAP\0");
    let hdr = proc_snap();
    let bytes = encoded(&hdr, 64, ProcSnapHeader::encode);
    assert_eq!(&bytes[..8], b"R9PSNAP\0");
    assert_eq!(&bytes[8..10], &0u16.to_le_bytes());
    assert_eq!(&bytes[36..40], &hdr.fd_count.to_le_bytes());
    assert_eq!(&bytes[40..44], &hdr.ns_mount_count.to_le_bytes());
    assert_eq!(&bytes[44..48], &128u32.to_le_bytes());
    assert_eq!(&bytes[10..22], &[
        (hdr.arch as u16).to_le_bytes()[0], (hdr.arch as u16).to_le_bytes()[1],
        hdr.proc_sec_flags.to_le_bytes()[0], hdr.proc_sec_flags.to_le_bytes()[1],
        hdr.proc_sec_flags.to_le_bytes()[2], hdr.proc_sec_flags.to_le_bytes()[3],
        hdr.pid.to_le_bytes()[0], hdr.pid.to_le_bytes()[1],
        hdr.pid.to_le_bytes()[2], hdr.pid.to_le_bytes()[3],
        hdr.thread_count.to_le_bytes()[0], hdr.thread_count.to_le_bytes()[1],
    ]);
    assert_eq!(&bytes[22..28], &[0; 6]);
    assert_eq!(&bytes[48..64], &[0; 16]);
    assert_eq!(ProcSnapHeader::decode(&bytes), Ok(hdr));
    assert_eq!(ProcSnapHeader::decode_identity(&bytes), Ok(hdr));

    for version in [1u16, 2, 3] {
        let mut old = bytes.clone();
        old[..8].copy_from_slice(b"R9PSNAP1");
        old[8..10].copy_from_slice(&version.to_le_bytes());
        assert_eq!(ProcSnapHeader::decode(&old), Err(MigWireError::BadMagic));
        assert_eq!(ProcSnapHeader::decode_identity(&old), Err(MigWireError::BadMagic));
    }
    for version in [1u16, 2, 3, 0xFFFF] {
        let mut bad = bytes.clone();
        bad[8..10].copy_from_slice(&version.to_le_bytes());
        assert_eq!(ProcSnapHeader::decode(&bad), Err(MigWireError::NonZeroReserved));
    }
    for len in [0u32, 1, 127, PSNAP_MAX_IDENTITY_BYTES + 1] {
        let mut bad = bytes.clone();
        bad[44..48].copy_from_slice(&len.to_le_bytes());
        assert_eq!(
            ProcSnapHeader::decode(&bad),
            Err(MigWireError::CountExceedsCeiling { count: len, max: PSNAP_MAX_IDENTITY_BYTES })
        );
    }
    let mut over = hdr;
    over.ns_mount_count = MAX_SNAP_NS_MOUNTS as u32 + 1;
    assert!(matches!(over.validate(), Err(MigWireError::CountExceedsCeiling { .. })));
    assert!(matches!(over.encode(&mut [0u8; 64]), Err(MigWireError::CountExceedsCeiling { .. })));
    let mut forged = bytes.clone();
    forged[40..44].copy_from_slice(&(MAX_SNAP_NS_MOUNTS as u32 + 1).to_le_bytes());
    assert!(matches!(ProcSnapHeader::decode(&forged), Err(MigWireError::CountExceedsCeiling { .. })));
    assert_eq!(
        hdr.encode_identity(&mut [0u8; 64], 0),
        Err(MigWireError::CountExceedsCeiling { count: 0, max: PSNAP_MAX_IDENTITY_BYTES })
    );
    let mut out = [0u8; 64];
    assert_eq!(hdr.encode_identity(&mut out, 464), Ok(64));
    assert_eq!(&out[44..48], &464u32.to_le_bytes());
    assert_eq!(ProcSnapHeader::decode(&out), Ok(hdr));
    assert_eq!(ProcSnapHeader::decode_with_identity(&out), Ok((hdr, 464)));
}

/// An fd record's mount slot is u32: the high half lives in bytes 62..64,
/// which v1 kept zero, so a v1 record decodes unchanged and a slot past
/// u16 (70,000) round trips in the same 64 bytes.
#[test]
fn mig_wire_snap_fd_mount_slot_is_u32_in_the_same_64_bytes() {
    for base in [fd_stateful(), fd_stateless(), fd_local()] {
        let v1 = encoded(&base, 64, SnapFdRecord::encode);
        assert_eq!(&v1[62..64], &[0, 0], "a slot below 65,536 is the v1 layout");
        let wide = SnapFdRecord { mount_slot: 70_000, ..base };
        let buf = encoded(&wide, 64, SnapFdRecord::encode);
        assert_eq!(&buf[6..8], &(70_000u32 as u16).to_le_bytes());
        assert_eq!(&buf[62..64], &1u16.to_le_bytes());
        assert_eq!(SnapFdRecord::decode(&buf), Ok(wide));
        let top = SnapFdRecord { mount_slot: u32::MAX, ..base };
        assert_eq!(SnapFdRecord::decode(&encoded(&top, 64, SnapFdRecord::encode)), Ok(top));
    }
}

#[test]
fn mig_wire_snap_fd_discriminates_stateful_stateless_and_local() {
    let stateful = encoded(&fd_stateful(), 64, SnapFdRecord::encode);
    assert_eq!(stateful[4], FD_KIND_STATEFUL);
    assert_eq!(stateful[33], 1);
    assert_eq!(SnapFdRecord::decode(&stateful), Ok(fd_stateful()));

    let stateless = encoded(&fd_stateless(), 64, SnapFdRecord::encode);
    assert_eq!(stateless[4], FD_KIND_STATELESS);
    assert_eq!(SnapFdRecord::decode(&stateless), Ok(fd_stateless()));

    let local = encoded(&fd_local(), 64, SnapFdRecord::encode);
    assert_eq!(local[4], FD_KIND_LOCAL_DEV);
    assert_eq!(&local[16..18], &[b'c', 1]);
    assert_eq!(SnapFdRecord::decode(&local), Ok(fd_local()));

    for kind in [0u8, 4, 0xFF] {
        let mut buf = stateful.clone();
        buf[4] = kind;
        assert_eq!(SnapFdRecord::decode(&buf), Err(MigWireError::InvalidFdRecordKind(kind)));
    }

    let mut zero_handle = stateful.clone();
    zero_handle[16..24].fill(0);
    assert!(matches!(SnapFdRecord::decode(&zero_handle), Err(MigWireError::Wire(_))));

    let mut bad_class = stateful.clone();
    bad_class[32] = 0;
    assert!(matches!(SnapFdRecord::decode(&bad_class), Err(MigWireError::Wire(_))));

    let zero_gen = SnapFdRecord {
        payload: SnapFdPayload::Stateful {
            handle: StatefulHandle { r#gen: 0, ..handle() },
            lease_generation: 0,
            volatility: VolatilityClass::Leased,
            chan_untrusted_wire: false,
        },
        ..fd_stateful()
    };
    let mut buf = [0u8; 64];
    assert!(matches!(zero_gen.encode(&mut buf), Err(MigWireError::Wire(_))));
}

// ---------------------------------------------------------------------------
// GPU state and the Venus replay ring
// ---------------------------------------------------------------------------

#[test]
fn mig_wire_gpu_rejects_non_venus_capset_zero_fence_and_unaligned_blob() {
    let mut hdr = gpu_state();
    hdr.capset_id = 3;
    assert_eq!(hdr.validate(), Err(MigWireError::InvalidVenusCapset(3)));

    let mut hdr = gpu_state();
    hdr.next_fence_id = 0;
    assert_eq!(hdr.validate(), Err(MigWireError::InvalidFenceCounter));

    let mut hdr = gpu_state();
    hdr.resource_count = 4097;
    assert_eq!(hdr.validate(), Err(MigWireError::CountExceedsCeiling { count: 4097, max: 4096 }));

    let mut res = gpu_resource();
    res.byte_size = 4097;
    assert_eq!(res.validate(), Err(MigWireError::UnalignedLength(4097)));

    let mut res = gpu_resource();
    res.res_id = 0;
    assert_eq!(res.validate(), Err(MigWireError::CountExceedsCeiling { count: 0, max: 1 }));

    let mut res = gpu_resource();
    res.flags &= !GRES_FLAG_VENTI_SCORE;
    assert_eq!(res.validate(), Err(MigWireError::UnexpectedVentiScore));

    let mut res = gpu_resource();
    res.venti_score = [0; 32];
    assert_eq!(res.validate(), Err(MigWireError::MissingVentiScore));

    let mut res = gpu_resource();
    res.wsys_surface_id = 0;
    assert_eq!(res.validate(), Err(MigWireError::InvalidWsysSurface));

    let mut res = gpu_resource();
    res.flags |= 1 << 6;
    assert_eq!(res.validate(), Err(MigWireError::UnknownFlags(res.flags as u32)));

    let mut buf = encoded(&gpu_state(), 64, GpuStateHeader::encode);
    buf[16..20].copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(GpuStateHeader::decode(&buf), Err(MigWireError::InvalidVenusCapset(3)));

    let mut buf = encoded(&gpu_resource(), 64, GpuResourceDesc::encode);
    buf[8..16].copy_from_slice(&4097u64.to_le_bytes());
    assert_eq!(GpuResourceDesc::decode(&buf), Err(MigWireError::UnalignedLength(4097)));
}

#[test]
fn mig_wire_venus_replay_bounds() {
    let mut hdr = venus_header();
    hdr.payload_byte_len = MAX_VENUS_REPLAY_BYTES;
    assert_eq!(hdr.validate(), Ok(()));

    let mut hdr = venus_header();
    hdr.payload_byte_len = MAX_VENUS_REPLAY_BYTES + 8;
    assert_eq!(
        hdr.validate(),
        Err(MigWireError::CountExceedsCeiling {
            count: MAX_VENUS_REPLAY_BYTES + 8,
            max: MAX_VENUS_REPLAY_BYTES,
        })
    );

    let mut hdr = venus_header();
    hdr.payload_byte_len = 17;
    assert_eq!(hdr.validate(), Err(MigWireError::UnalignedLength(17)));

    let mut hdr = venus_header();
    hdr.head_seq = 3;
    hdr.tail_seq = 2;
    assert_eq!(hdr.validate(), Err(MigWireError::CountExceedsCeiling { count: 1, max: 0 }));

    assert_eq!(VenusCmdKind::from_u16(1), Ok(VenusCmdKind::CreateInstance));
    assert_eq!(VenusCmdKind::from_u16(9), Ok(VenusCmdKind::CreateSamplerOrView));
    for kind in [0u16, 10, 0xFFFF] {
        assert_eq!(VenusCmdKind::from_u16(kind), Err(MigWireError::InvalidVenusCmdType(kind)));
    }

    let mut rec = venus_record();
    rec.venus_pkt_len = MAX_VENUS_REPLAY_BYTES + 1;
    let mut buf = [0u8; 16];
    assert_eq!(
        rec.encode(&mut buf),
        Err(MigWireError::CountExceedsCeiling {
            count: MAX_VENUS_REPLAY_BYTES + 1,
            max: MAX_VENUS_REPLAY_BYTES,
        })
    );

    let mut buf = encoded(&venus_record(), 16, VenusReplayRecordHdr::encode);
    buf[0..2].copy_from_slice(&10u16.to_le_bytes());
    assert_eq!(VenusReplayRecordHdr::decode(&buf), Err(MigWireError::InvalidVenusCmdType(10)));
}

// ---------------------------------------------------------------------------
// VM state
// ---------------------------------------------------------------------------

#[test]
fn mig_wire_vm_state_enforces_vcpus_and_irqchip_arch_match() {
    for vcpus in [0u16, 65, 0xFFFF] {
        let mut hdr = vm_header(MigArch::X86_64);
        hdr.vcpu_count = vcpus;
        assert_eq!(hdr.validate(), Err(MigWireError::InvalidVcpuCount(vcpus)));
    }

    let mut hdr = vm_header(MigArch::X86_64);
    hdr.irqchip_kind = IRQCHIP_AARCH64_VGICV3;
    assert_eq!(hdr.validate(), Err(MigWireError::UnsupportedArch(IRQCHIP_AARCH64_VGICV3)));

    let mut hdr = vm_header(MigArch::Aarch64);
    hdr.irqchip_kind = IRQCHIP_X86_LAPIC_IOAPIC;
    assert_eq!(hdr.validate(), Err(MigWireError::UnsupportedArch(IRQCHIP_X86_LAPIC_IOAPIC)));

    let mut hdr = vm_header(MigArch::X86_64);
    hdr.vcpu_blob_bytes = 7;
    assert_eq!(hdr.validate(), Err(MigWireError::UnalignedLength(7)));

    let mut hdr = vm_header(MigArch::X86_64);
    hdr.irqchip_blob_bytes = 9;
    assert_eq!(hdr.validate(), Err(MigWireError::UnalignedLength(9)));

    let mut buf = encoded(&vm_header(MigArch::X86_64), 64, VmStateHeader::encode);
    buf[14..16].copy_from_slice(&IRQCHIP_AARCH64_VGICV3.to_le_bytes());
    assert_eq!(
        VmStateHeader::decode(&buf),
        Err(MigWireError::UnsupportedArch(IRQCHIP_AARCH64_VGICV3))
    );
}

// ---------------------------------------------------------------------------
// Treclaim / Rreclaim live-swap
// ---------------------------------------------------------------------------

#[test]
fn mig_wire_treclaim_rejects_same_node_empty_batch_and_immutable_fids() {
    let mut hdr = treclaim();
    hdr.dst_node_id = hdr.src_node_id;
    assert_eq!(hdr.validate(), Err(MigWireError::SameSourceAndTargetNode));

    let mut hdr = treclaim();
    hdr.entry_count = 0;
    assert_eq!(hdr.validate(), Err(MigWireError::EmptyReclaimBatch));

    let mut hdr = treclaim();
    hdr.entry_count = MAX_RECLAIM_BATCH + 1;
    assert_eq!(hdr.validate(), Err(MigWireError::CountExceedsCeiling { count: 1025, max: 1024 }));

    let mut hdr = treclaim();
    hdr.flags = RECLAIM_FLAG_ATOMIC_2PL;
    assert_eq!(hdr.validate(), Err(MigWireError::UnknownFlags(RECLAIM_FLAG_ATOMIC_2PL as u32)));

    let mut hdr = treclaim();
    hdr.flags |= 1 << 2;
    assert_eq!(hdr.validate(), Err(MigWireError::UnknownFlags(hdr.flags as u32)));

    let mut entry = reclaim_entry();
    entry.volatility = VolatilityClass::Immutable;
    assert_eq!(entry.validate(), Err(MigWireError::ImmutableHandleInLiveSwap));

    let mut entry = reclaim_entry();
    entry.requested_lease_mode = 3;
    assert_eq!(entry.validate(), Err(MigWireError::UnknownFlags(3)));

    let mut entry = reclaim_entry();
    entry.handle = StatefulHandle { r#gen: 0, ..handle() };
    assert!(matches!(entry.validate(), Err(MigWireError::Wire(_))));

    let mut buf = encoded(&treclaim(), 96, TreclaimBatchHdr::encode);
    buf.copy_within(32..48, 48);
    assert_eq!(TreclaimBatchHdr::decode(&buf), Err(MigWireError::SameSourceAndTargetNode));
}

#[test]
fn mig_wire_treclaim_proof_input_is_canonical_40_bytes() {
    let hdr = treclaim();
    let input = hdr.build_proof_input();
    assert_eq!(input.len(), 40);
    assert_eq!(&input[0..16], &[1u8; 16]);
    assert_eq!(&input[16..32], &[2u8; 16]);
    assert_eq!(&input[32..40], &hdr.batch_nonce.to_le_bytes());

    let mut msg = Vec::new();
    msg.extend_from_slice(HANDOFF_PROOF_DOMAIN);
    msg.extend_from_slice(&input);
    assert_eq!(hdr.compute_handoff_proof(&PROOF_KEY), blake3_keyed(&PROOF_KEY, &msg));
    assert_eq!(compute_handoff_proof(&hdr, &PROOF_KEY), blake3_keyed(&PROOF_KEY, &msg));
    assert_eq!(hdr.verify_handoff_proof(&PROOF_KEY), Ok(()));
    assert_eq!(verify_handoff_proof(&hdr, &PROOF_KEY), Ok(()));
}

#[test]
fn mig_wire_treclaim_rejects_tampered_handoff_proof() {
    let hdr = treclaim();
    assert_eq!(hdr.verify_handoff_proof(&PROOF_KEY), Ok(()));

    let mut wrong_key = PROOF_KEY;
    wrong_key[0] ^= 0xFF;
    assert_eq!(hdr.verify_handoff_proof(&wrong_key), Err(MigWireError::HandoffProofMismatch));

    let mut tampered = hdr;
    tampered.handoff_proof[31] ^= 1;
    assert_eq!(tampered.verify_handoff_proof(&PROOF_KEY), Err(MigWireError::HandoffProofMismatch));

    let mut tampered = hdr;
    tampered.batch_nonce ^= 1;
    assert_eq!(tampered.verify_handoff_proof(&PROOF_KEY), Err(MigWireError::HandoffProofMismatch));

    let mut tampered = hdr;
    tampered.src_node_id[0] ^= 1;
    assert_eq!(tampered.verify_handoff_proof(&PROOF_KEY), Err(MigWireError::HandoffProofMismatch));

    let mut tampered = hdr;
    tampered.dst_node_id[15] ^= 1;
    assert_eq!(tampered.verify_handoff_proof(&PROOF_KEY), Err(MigWireError::HandoffProofMismatch));
}

#[test]
fn mig_wire_rreclaim_status_and_results() {
    for status in [
        RECLAIM_STATUS_COMMITTED,
        RECLAIM_STATUS_ABORTED_VALIDATION,
        RECLAIM_STATUS_ABORTED_CRL,
        RECLAIM_STATUS_ABORTED_CONFLICT,
    ] {
        let mut hdr = rreclaim();
        hdr.status = status;
        assert_eq!(hdr.validate(), Ok(()));
        let mut buf = [0u8; 64];
        assert_eq!(hdr.encode(&mut buf), Ok(64));
        assert_eq!(RreclaimBatchHdr::decode(&buf), Ok(hdr));
    }

    let mut hdr = rreclaim();
    hdr.status = 4;
    assert_eq!(hdr.validate(), Err(MigWireError::UnknownFlags(4)));

    let mut hdr = rreclaim();
    hdr.committed_count = MAX_RECLAIM_BATCH + 1;
    assert_eq!(hdr.validate(), Err(MigWireError::UnknownFlags(1025)));

    let mut res = swap_result();
    res.granted_lease_mode = 3;
    assert_eq!(res.validate(), Err(MigWireError::UnknownFlags(3)));

    let mut res = swap_result();
    res.active_handle = StatefulHandle { r#gen: 0, ..handle() };
    assert!(matches!(res.validate(), Err(MigWireError::Wire(_))));

    let mut buf = encoded(&swap_result(), 24, ReclaimSwapResult::encode);
    buf[8..16].fill(0);
    assert!(matches!(ReclaimSwapResult::decode(&buf), Err(MigWireError::Wire(_))));
}
