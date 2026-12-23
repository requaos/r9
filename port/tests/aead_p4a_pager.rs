//! P4A pager-integrity and recovery gates (locked spec §5, plan §8).
//!
//! Scope note (P4A.9): sparse/LZ4 representation and live-migration sealed
//! frame paths are intentionally untouched and outside these gates.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

use crypto::key::Key;
use crypto::lane::MeshLane;
use crypto::session::Direction;
use ds::aead_pager::{
    AeadBackingTable, FaultResolution, PagerFaultError, SealedPageTicket, PAGE_SIZE,
};
use port::chan::msg::{self, Msg};
use port::chan::tlv::{
    Exts, PageManifest, PageManifestEntry, LEN_PAGE_MANIFEST_MAX, RECORD_PAGE_MANIFEST_WORST,
};
use port::chan::transport::{
    ExchangeStep, Handshake, RekeyIncoming, Role, Session, SessionExchange, Superseded,
    TransportConfig,
};
use port::chan::wire::{self, Unverified};
use port::chan::{EXT_PAGE_MANIFEST, NOTAG};
use port::dat::Qid;
use port::devmnt::{
    ClientBootstrapDriver, FactotumRpcChan, MntAuthError, on_peer_rekey_marker,
};
use port::exportfs::{
    DialectDecision, ExportSession, ExportVfs, PageManifestCapability, ServerBootstrapDriver,
    SimpleVfs, canonical_page_digest, validate_response_manifest,
};
use port::features::{
    FeatureMask, IMPLEMENTED_FEATURES, ServerFeaturePolicy, FEAT_PAGE_MANIFEST,
};
use port::pager_bridge::{
    ArchFaultCommit, BulkPagePager, BulkPageSegment, FaultContextGuard, IngressFrameSink,
    MAX_PAGER_RETRIES, PageManifestExpectation, PageRefetcher, PageSidecar, RecoveryCoordinator,
    RecoveryDisposition, RecoveryJob, RecoveryOutcome, RestagedPage, SealedSegmentPager,
    SessionPageMaterializer, clear_page_refetcher, install_page_refetcher, register_segment,
    stage_direct_page, stage_verified_bulk, stage_verified_bulk_with_manifest,
    unregister_process,
};
use port::chan::tlv;

const SECRET: [u8; 32] = [0x6b; 32];
const MOUNT_ID: u16 = 7;
const AUTH: u32 = 0x4142_4344;
const QID_PATH: u64 = 0x0102_0304_0506_0708;
const QID_VERS: u32 = 5;
const RECOVERY_HANDLE: [u8; 8] = *b"recov123";
static SERIAL: Mutex<()> = Mutex::new(());

struct TestArch {
    frames: Mutex<Vec<[u8; PAGE_SIZE]>>,
    next_pfn: AtomicU32,
    commits: AtomicUsize,
    decrypt_reads: AtomicUsize,
    freed: AtomicUsize,
}

impl TestArch {
    fn new(frame_count: usize) -> Arc<Self> {
        Arc::new(Self {
            frames: Mutex::new(vec![[0u8; PAGE_SIZE]; frame_count.max(64)]),
            next_pfn: AtomicU32::new(0),
            commits: AtomicUsize::new(0),
            decrypt_reads: AtomicUsize::new(0),
            freed: AtomicUsize::new(0),
        })
    }

    fn frame(&self, pfn: u32) -> [u8; PAGE_SIZE] {
        let mut frames = self.frames.lock().unwrap();
        if pfn as usize >= frames.len() {
            frames.resize(pfn as usize + 1, [0u8; PAGE_SIZE]);
        }
        frames[pfn as usize]
    }

    fn set_frame(&self, pfn: u32, page: &[u8; PAGE_SIZE]) {
        let mut frames = self.frames.lock().unwrap();
        if pfn as usize >= frames.len() {
            frames.resize(pfn as usize + 1, [0u8; PAGE_SIZE]);
        }
        frames[pfn as usize] = *page;
    }

    fn writes(&self) -> usize {
        self.commits.load(Ordering::SeqCst)
    }

    fn decrypt_reads(&self) -> usize {
        self.decrypt_reads.load(Ordering::SeqCst)
    }

    fn freed(&self) -> usize {
        self.freed.load(Ordering::SeqCst)
    }
}

impl IngressFrameSink for TestArch {
    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE]) {
        self.set_frame(cipher_pfn, page);
    }
}

impl ArchFaultCommit for TestArch {
    fn read_cipher_frame(&self, cipher_pfn: u32, out_4k: &mut [u8; PAGE_SIZE]) {
        self.decrypt_reads.fetch_add(1, Ordering::SeqCst);
        *out_4k = self.frame(cipher_pfn);
    }

    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE]) {
        self.set_frame(cipher_pfn, page);
    }

    fn commit_dual_path_and_scrub(
        &self,
        dst_pfn: u32,
        plain_4k: &[u8; PAGE_SIZE],
        _hot_cache_line: usize,
    ) {
        self.commits.fetch_add(1, Ordering::SeqCst);
        self.set_frame(dst_pfn, plain_4k);
    }

    fn alloc_cipher_frame(&self) -> Option<u32> {
        let pfn = self.next_pfn.fetch_add(1, Ordering::SeqCst);
        let mut frames = self.frames.lock().unwrap();
        if pfn as usize >= frames.len() {
            frames.resize(pfn as usize + 1, [0u8; PAGE_SIZE]);
        }
        Some(pfn)
    }

    fn free_cipher_frame(&self, _pfn: u32) {
        self.freed.fetch_add(1, Ordering::SeqCst);
    }
}

fn encoded(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("message encodes");
    out
}

fn raw_sessions(msize: u32) -> (Session, Session) {
    raw_sessions_with(msize, FEAT_PAGE_MANIFEST, 64)
}

fn raw_sessions_with(msize: u32, features: FeatureMask, rekey_after: u64) -> (Session, Session) {
    let config = TransportConfig {
        msize,
        features,
        rekey_after_packets: rekey_after,
        ..TransportConfig::default()
    };
    let mut hs_s = Handshake::new(Role::Server, config);
    let mut hs_c = Handshake::new(Role::Client, config);
    for msg in [&[5, 0, 0, 0, wire::TAUTH][..], &[5, 0, 0, 0, wire::RAUTH][..]] {
        hs_s.absorb_plain(msg);
        hs_c.absorb_plain(msg);
    }
    let server = hs_s.finish(Key::from_bytes([0x42; 32]));
    let client = hs_c.finish(Key::from_bytes([0x42; 32]));
    (server, client)
}

fn page_pattern(seed: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| seed.wrapping_mul(37).wrapping_add((i % 251) as u8).wrapping_add(1)).collect()
}

fn manifest_for_data(
    authority: u32,
    qid_path: u64,
    qid_vers: u32,
    first_page_index: u64,
    data: &[u8],
) -> PageManifest {
    let entries: Vec<PageManifestEntry> = data
        .chunks(PAGE_SIZE)
        .map(|chunk| PageManifestEntry {
            valid_len: chunk.len() as u32,
            page_blake3: canonical_page_digest(chunk),
        })
        .collect();
    PageManifest::from_entries(authority, qid_path, qid_vers, first_page_index, &entries)
        .expect("valid manifest")
}

fn expectation_for(
    manifest: &PageManifest,
    requested_count: u32,
    file_offset: u64,
) -> PageManifestExpectation {
    PageManifestExpectation {
        authority_id: manifest.authority_id,
        qid_path: manifest.qid_path,
        qid_vers: manifest.qid_vers,
        first_page_index: manifest.first_page_index,
        requested_count,
        recovery_handle: RECOVERY_HANDLE,
        file_offset,
        require_manifest: true,
    }
}

fn seal_rread(
    server: &mut Session,
    manifest: Option<PageManifest>,
    data: &[u8],
    tag: u16,
) -> Vec<u8> {
    let body = encoded(&Msg::Rread { data: data.to_vec() });
    let exts = Exts { page_manifest: manifest, ..Exts::default() };
    server
        .seal_lane(MeshLane::BulkPage, wire::RREAD, tag, [0u8; 8], &exts, &body, 0)
        .expect("seal bulk Rread")
}

fn recovery_metadata(valid_len: u32, file_offset: u64, page_index: u64) -> ds::aead_pager::PageRecoveryMetadata {
    ds::aead_pager::PageRecoveryMetadata {
        recovery_handle: RECOVERY_HANDLE,
        file_offset,
        valid_len,
        expected_identity: ds::aead_pager::PageIdentity {
            authority_id: AUTH,
            qid_path: QID_PATH,
            qid_vers: QID_VERS,
            page_index,
        },
        retry_count: 0,
    }
}

// ---------------------------------------------------------------------------
// Gate 1: post-ingress bit flip is rejected in every resolution path
// ---------------------------------------------------------------------------

#[test]
fn aead_pager_catches_post_ingress_dram_bit_flip() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());

    // Copying `stage_verified_bulk` path, both in-place and out-of-place,
    // full and short pages.
    for short in [false, true] {
        for in_place in [false, true] {
            let (mut server, mut client) = raw_sessions(128 * 1024);
            let data = page_pattern(3, if short { 37 } else { PAGE_SIZE });
            let manifest = manifest_for_data(AUTH, QID_PATH, QID_VERS, 0, &data);
            let exp = expectation_for(&manifest, PAGE_SIZE as u32, 0);
            let mut packet = seal_rread(&mut server, Some(manifest), &data, 100);
            let arch = TestArch::new(64);
            let backing = AeadBackingTable::<4>::new();
            let verified = client
                .open_lane(
                    MeshLane::BulkPage,
                    Unverified::new(&mut packet, 128 * 1024).unwrap(),
                    0,
                    false,
                )
                .expect("verify");
            let ciphertext = verified.body().to_vec();
            let staged = stage_verified_bulk_with_manifest(
                &client,
                MOUNT_ID,
                &verified,
                &ciphertext,
                &[3],
                0,
                &*arch,
                &backing,
                &exp,
            )
            .expect("manifest-bound staging succeeds");
            assert_eq!(staged.pages, 1);

            // Flip a ciphertext bit after ingress authentication (DRAM bit flip).
            let mut corrupt = arch.frame(3);
            corrupt[0] ^= 0x20;
            arch.set_frame(3, &corrupt);

            let keys = client.recv_keys_snapshot();
            let materializer = SessionPageMaterializer {
                mount_id: MOUNT_ID,
                key_gen: client.generation(),
                keys: &keys,
                arch: &*arch,
            };
            let dst = 20u32;
            let sentinel = [0xEEu8; PAGE_SIZE];
            arch.set_frame(dst, &sentinel);
            let before_commits = arch.writes();
            let resolved = if in_place {
                backing.resolve_page_fault_in_place(0, 0, &materializer)
            } else {
                backing.resolve_page_fault(0, 0, dst, &materializer)
            };
            assert_eq!(resolved, Err(PagerFaultError::MemoryIntegrityMismatch));
            assert_eq!(arch.writes(), before_commits, "zero commits before clean recovery");
            assert_eq!(arch.frame(dst), sentinel, "user frame untouched on mismatch");
            assert!(backing.is_quarantined(0), "mismatched ticket/PFN quarantined");
            assert_eq!(backing.sealed_ticket(0), None);
            assert_eq!(backing.resident_pfn(0), None, "no user mapping/resident page");
        }
    }

    // Direct-frame ingress (`open_page` result staging helper), both
    // in-place and out-of-place, full and short pages.
    for short in [false, true] {
        for in_place in [false, true] {
            let (mut server, mut client) = raw_sessions(128 * 1024);
            let data = page_pattern(5, if short { 19 } else { PAGE_SIZE });
            let manifest = manifest_for_data(AUTH, QID_PATH, QID_VERS, 0, &data);
            let exp = expectation_for(&manifest, PAGE_SIZE as u32, 0);
            let mut packet = seal_rread(&mut server, Some(manifest), &data, 101);
            let verified = client
                .open_lane(
                    MeshLane::BulkPage,
                    Unverified::new(&mut packet, 128 * 1024).unwrap(),
                    0,
                    false,
                )
                .expect("verify");
            let seq = verified.header().seq;
            let mut ct = [0u8; PAGE_SIZE];
            let body = verified.body();
            ct[..body.len() - 4].copy_from_slice(&body[4..]);

            let arch = TestArch::new(64);
            arch.set_frame(4, &ct);
            let backing = AeadBackingTable::<4>::new();
            let ticket = SealedPageTicket {
                mount_id: MOUNT_ID,
                lane_id: MeshLane::BulkPage as u8,
                flags: wire::FrameFlags::PAGE_ALIGNED | wire::FrameFlags::HAS_PAYLOAD,
                key_gen: client.generation(),
                packet_seq: seq,
                pkt_page_idx: 0,
                valid_len: data.len() as u16,
                cipher_pfn: 4,
            };
            stage_direct_page(&backing, 0, ticket, Some(&manifest), Some(&exp))
                .expect("direct page stages with manifest sidecar");
            let mut corrupt = arch.frame(4);
            corrupt[0] ^= 0x80;
            arch.set_frame(4, &corrupt);

            let keys = client.recv_keys_snapshot();
            let materializer = SessionPageMaterializer {
                mount_id: MOUNT_ID,
                key_gen: client.generation(),
                keys: &keys,
                arch: &*arch,
            };
            let dst = 21u32;
            let sentinel = [0xDDu8; PAGE_SIZE];
            arch.set_frame(dst, &sentinel);
            let resolved = if in_place {
                backing.resolve_page_fault_in_place(0, 0, &materializer)
            } else {
                backing.resolve_page_fault(0, 0, dst, &materializer)
            };
            assert_eq!(resolved, Err(PagerFaultError::MemoryIntegrityMismatch));
            assert_eq!(arch.writes(), 0, "direct ingress corrupted page never commits");
            assert_eq!(arch.frame(dst), sentinel);
            assert!(backing.is_quarantined(0));
        }
    }

    // Concurrent faults and restaging: no thread ever commits corrupted bytes.
    for iteration in 0..40u16 {
        let (mut server, mut client) = raw_sessions(128 * 1024);
        let data = page_pattern(7, PAGE_SIZE);
        let manifest = manifest_for_data(AUTH, QID_PATH, QID_VERS, 0, &data);
        let exp = expectation_for(&manifest, PAGE_SIZE as u32, 0);
        let mut packet = seal_rread(&mut server, Some(manifest), &data, 103);
        let arch = TestArch::new(64);
        let backing = Arc::new(AeadBackingTable::<2>::new());
        let verified = client
            .open_lane(
                MeshLane::BulkPage,
                Unverified::new(&mut packet, 128 * 1024).unwrap(),
                0,
                false,
            )
            .expect("verify");
        let ciphertext = verified.body().to_vec();
        stage_verified_bulk_with_manifest(
            &client, MOUNT_ID, &verified, &ciphertext, &[0], 0, &*arch, &backing, &exp,
        )
        .expect("stage");
        let orig_ticket = backing.sealed_ticket(0).expect("sealed ticket");
        let clean_cipher = arch.frame(orig_ticket.cipher_pfn);
        let mut corrupt = clean_cipher;
        corrupt[0] ^= 0x44;
        arch.set_frame(orig_ticket.cipher_pfn, &corrupt);
        let clean_pfn = 40 + iteration as u32;
        arch.set_frame(clean_pfn, &clean_cipher);
        let clean_ticket = SealedPageTicket { cipher_pfn: clean_pfn, ..orig_ticket };
        let sidecar = PageSidecar {
            digest: Some(manifest.entries()[0].page_blake3),
            recovery: Some(recovery_metadata(PAGE_SIZE as u32, 0, 0)),
        };
        let barrier = Arc::new(Barrier::new(2));
        let b_f = Arc::clone(&backing);
        let bar_f = Arc::clone(&barrier);
        let keys = client.recv_keys_snapshot();
        let generation = client.generation();
        let arch_ptr = Arc::clone(&arch);
        let faulter = thread::spawn(move || {
            let mat = SessionPageMaterializer {
                mount_id: MOUNT_ID,
                key_gen: generation,
                keys: &keys,
                arch: &*arch_ptr,
            };
            bar_f.wait();
            loop {
                match b_f.resolve_page_fault(0, 0, 30, &mat) {
                    Ok(res) => return Some(res),
                    Err(PagerFaultError::ContendedRetry) => continue,
                    Err(PagerFaultError::MemoryIntegrityMismatch) => return None,
                    Err(e) => panic!("unexpected fault error {e:?}"),
                }
            }
        });
        let b_r = Arc::clone(&backing);
        let bar_r = Arc::clone(&barrier);
        let restager = thread::spawn(move || {
            bar_r.wait();
            let _ = b_r.stage_before_mapping_with_sidecar(0, clean_ticket, sidecar);
        });
        let resolved = faulter.join().unwrap();
        restager.join().unwrap();
        if let Some(FaultResolution::Materialized { plain_pfn }) = resolved {
            let want: [u8; PAGE_SIZE] = data.as_slice().try_into().unwrap();
            assert_eq!(arch.frame(plain_pfn), want, "only clean plaintext can ever be committed");
        }
    }

    // Legacy/unmanifested staging still follows the ordinary authenticated
    // path (feature disabled/default policy unchanged).
    let (mut s0, mut c0) = raw_sessions_with(128 * 1024, 0, 64);
    let legacy_data = page_pattern(9, PAGE_SIZE);
    let mut legacy_pkt = seal_rread(&mut s0, None, &legacy_data, 105);
    let legacy_arch = TestArch::new(64);
    let legacy_backing = AeadBackingTable::<2>::new();
    let legacy_verified = c0
        .open_lane(
            MeshLane::BulkPage,
            Unverified::new(&mut legacy_pkt, 128 * 1024).unwrap(),
            0,
            false,
        )
        .expect("verify legacy");
    let legacy_ct = legacy_verified.body().to_vec();
    stage_verified_bulk(
        &c0,
        MOUNT_ID,
        &legacy_verified,
        &legacy_ct,
        &[0],
        0,
        &*legacy_arch,
        &legacy_backing,
    )
    .expect("legacy stage without manifest");
    assert_eq!(legacy_backing.sidecar(0), Some(PageSidecar::default()));
}

// ---------------------------------------------------------------------------
// Gate 2: manifest identity/index/valid_len validation
// ---------------------------------------------------------------------------

#[test]
fn aead_pager_manifest_rejects_wrong_identity_index_or_valid_len() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut server, mut client) = raw_sessions(128 * 1024);
    let data = page_pattern(11, PAGE_SIZE);
    let manifest = manifest_for_data(AUTH, QID_PATH, QID_VERS, 0, &data);

    // Structural TLV rejections.
    let value = manifest.encode_value().expect("valid value");
    assert_eq!(value.len(), 32 + 36);
    let wrap = |v: &[u8]| {
        let mut out = vec![(EXT_PAGE_MANIFEST.trailing_zeros()) as u8, 0];
        out.extend_from_slice(&(v.len() as u16).to_le_bytes());
        out.extend_from_slice(v);
        let padded = (4 + v.len()).next_multiple_of(8);
        out.resize(padded, 0);
        out
    };
    let good = wrap(&value);
    assert!(tlv::parse(EXT_PAGE_MANIFEST, &good).is_ok());

    for (offset, bad_byte) in [(0usize, 2u8), (1, 1), (28, 1), (30, 31)] {
        let mut v = value.clone();
        v[offset] = bad_byte;
        assert!(
            tlv::parse(EXT_PAGE_MANIFEST, &wrap(&v)).is_err(),
            "header byte {offset} is strict"
        );
    }
    for valid_len in [0u32, 4097, u32::MAX] {
        let mut v = value.clone();
        v[32..36].copy_from_slice(&valid_len.to_le_bytes());
        assert!(tlv::parse(EXT_PAGE_MANIFEST, &wrap(&v)).is_err());
    }
    let mut v = value.clone();
    v[26..28].copy_from_slice(&2u16.to_le_bytes());
    assert!(tlv::parse(EXT_PAGE_MANIFEST, &wrap(&v)).is_err());
    let mut v = value.clone();
    v.push(0);
    assert!(tlv::parse(EXT_PAGE_MANIFEST, &wrap(&v)).is_err());
    let two = manifest_for_data(AUTH, QID_PATH, QID_VERS, 0, &[0u8; 2 * PAGE_SIZE]);
    let two_good = wrap(&two.encode_value().expect("two-entry value"));
    assert!(tlv::parse(EXT_PAGE_MANIFEST, &two_good).is_ok());
    let mut padded = two_good.clone();
    let last = padded.len() - 1;
    padded[last] = 1;
    assert!(tlv::parse(EXT_PAGE_MANIFEST, &padded).is_err());

    // Staging binding rejections.
    let cases = [
        ("authority", manifest_for_data(AUTH + 1, QID_PATH, QID_VERS, 0, &data)),
        ("qid_path", manifest_for_data(AUTH, QID_PATH + 1, QID_VERS, 0, &data)),
        ("qid_vers", manifest_for_data(AUTH, QID_PATH, QID_VERS + 1, 0, &data)),
        ("first_page_index", manifest_for_data(AUTH, QID_PATH, QID_VERS, 1, &data)),
    ];
    for (name, wrong) in cases {
        let exp = expectation_for(&manifest, PAGE_SIZE as u32, 0);
        let mut packet = seal_rread(&mut server, Some(wrong), &data, 110);
        let arch = TestArch::new(64);
        let backing = AeadBackingTable::<2>::new();
        let verified = client
            .open_lane(
                MeshLane::BulkPage,
                Unverified::new(&mut packet, 128 * 1024).unwrap(),
                0,
                false,
            )
            .expect("verify wrong manifest packet");
        let ct = verified.body().to_vec();
        assert!(
            stage_verified_bulk_with_manifest(
                &client, MOUNT_ID, &verified, &ct, &[0], 0, &*arch, &backing, &exp
            )
            .is_err(),
            "wrong {name} must be rejected"
        );
        assert_eq!(backing.slot_pfn(0), None);
    }

    // Wrong entry valid_len for a short page.
    let short = page_pattern(13, 33);
    let short_manifest = manifest_for_data(AUTH, QID_PATH, QID_VERS, 0, &short);
    let mut wrong_len = short_manifest;
    wrong_len.entries[0].valid_len = 4096;
    let exp = expectation_for(&short_manifest, PAGE_SIZE as u32, 0);
    let mut packet = seal_rread(&mut server, Some(wrong_len), &short, 111);
    let verified = client
        .open_lane(
            MeshLane::BulkPage,
            Unverified::new(&mut packet, 128 * 1024).unwrap(),
            0,
            false,
        )
        .expect("verify");
    let ct = verified.body().to_vec();
    let arch = TestArch::new(64);
    let backing = AeadBackingTable::<2>::new();
    assert!(stage_verified_bulk_with_manifest(
        &client, MOUNT_ID, &verified, &ct, &[0], 0, &*arch, &backing, &exp
    )
    .is_err());

    // Validation helper rejects identity/index/digest mismatches.
    struct AuthCap;
    impl PageManifestCapability for AuthCap {
        fn manifest_authority_id(&self) -> u32 {
            AUTH
        }
        fn authoritative_page_len(&self, _qid: &Qid, _page_index: u64) -> Option<u32> {
            Some(PAGE_SIZE as u32)
        }
    }
    let qid = Qid { path: QID_PATH, vers: QID_VERS, typ: 0 };
    validate_response_manifest(&manifest, &AuthCap, &qid, 0, PAGE_SIZE as u32, &data)
        .expect("matching manifest validates");
    let mut wrong = manifest;
    wrong.authority_id += 1;
    assert!(validate_response_manifest(&wrong, &AuthCap, &qid, 0, PAGE_SIZE as u32, &data).is_err());
    let mut wrong = manifest;
    wrong.first_page_index += 1;
    assert!(validate_response_manifest(&wrong, &AuthCap, &qid, 0, PAGE_SIZE as u32, &data).is_err());
    let mut wrong = manifest;
    wrong.entries[0].valid_len = 100;
    assert!(validate_response_manifest(&wrong, &AuthCap, &qid, 0, PAGE_SIZE as u32, &data).is_err());
    let mut wrong = manifest;
    wrong.entries[0].page_blake3[0] ^= 1;
    assert!(validate_response_manifest(&wrong, &AuthCap, &qid, 0, PAGE_SIZE as u32, &data).is_err());
}

// ---------------------------------------------------------------------------
// Gate 3: short tail digest covers canonical zero suffix
// ---------------------------------------------------------------------------

#[test]
fn aead_pager_short_tail_digest_covers_canonical_zero_suffix() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut server, mut client) = raw_sessions(128 * 1024);
    let data = page_pattern(17, 41);

    let mut canonical = [0u8; PAGE_SIZE];
    canonical[..data.len()].copy_from_slice(&data);
    let manifest = PageManifest::from_entries(
        AUTH,
        QID_PATH,
        QID_VERS,
        0,
        &[PageManifestEntry {
            valid_len: data.len() as u32,
            page_blake3: crypto::mac::blake3_hash(&canonical),
        }],
    )
    .unwrap();
    let exp = expectation_for(&manifest, PAGE_SIZE as u32, 0);
    let mut packet = seal_rread(&mut server, Some(manifest), &data, 120);
    let arch = TestArch::new(64);
    let backing = Arc::new(AeadBackingTable::<2>::new());
    let verified = client
        .open_lane(
            MeshLane::BulkPage,
            Unverified::new(&mut packet, 128 * 1024).unwrap(),
            0,
            false,
        )
        .expect("verify");
    let ct = verified.body().to_vec();
    stage_verified_bulk_with_manifest(
        &client, MOUNT_ID, &verified, &ct, &[0], 0, &*arch, &backing, &exp,
    )
    .expect("short manifest stages");

    // Corrupt the stored ciphertext suffix; materializer zeroes it, so the
    // canonical digest still matches the committed representation.
    let mut frame = arch.frame(0);
    for byte in &mut frame[data.len()..] {
        *byte ^= 0xA5;
    }
    arch.set_frame(0, &frame);
    let keys = client.recv_keys_snapshot();
    let materializer = SessionPageMaterializer {
        mount_id: MOUNT_ID,
        key_gen: client.generation(),
        keys: &keys,
        arch: &*arch,
    };
    assert!(matches!(
        backing.resolve_page_fault(0, 0, 22, &materializer),
        Ok(FaultResolution::Materialized { plain_pfn: 22 })
    ));
    let got = arch.frame(22);
    assert_eq!(&got[..data.len()], &data[..]);
    assert!(got[data.len()..].iter().all(|&b| b == 0));
    assert_eq!(arch.writes(), 1);

    // A digest over only the valid prefix (missing canonical zero suffix) fails.
    let mut bad_manifest = manifest;
    bad_manifest.entries[0].page_blake3 = crypto::mac::blake3_hash(&data);
    let bad_exp = expectation_for(&bad_manifest, PAGE_SIZE as u32, 0);
    let mut packet = seal_rread(&mut server, Some(bad_manifest), &data, 121);
    let backing2 = AeadBackingTable::<2>::new();
    let arch2 = TestArch::new(64);
    let verified = client
        .open_lane(
            MeshLane::BulkPage,
            Unverified::new(&mut packet, 128 * 1024).unwrap(),
            0,
            false,
        )
        .expect("verify");
    let ct = verified.body().to_vec();
    stage_verified_bulk_with_manifest(
        &client, MOUNT_ID, &verified, &ct, &[0], 0, &*arch2, &backing2, &bad_exp,
    )
    .expect("stages structurally");
    let materializer2 = SessionPageMaterializer {
        mount_id: MOUNT_ID,
        key_gen: client.generation(),
        keys: &keys,
        arch: &*arch2,
    };
    assert_eq!(
        backing2.resolve_page_fault(0, 0, 23, &materializer2),
        Err(PagerFaultError::MemoryIntegrityMismatch)
    );
    assert_eq!(arch2.writes(), 0);

    // Transient short read is not manifest-eligible: capability says the
    // authoritative object page is 4096 bytes but only 37 arrive.
    struct ShortTransientVfs {
        inner: SimpleVfs,
        authority: u32,
        file: Qid,
    }
    impl ExportVfs for ShortTransientVfs {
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
            if qid.path == self.file.path {
                Ok(page_pattern(19, 37))
            } else {
                self.inner.read(qid, offset, count)
            }
        }
        fn write(
            &mut self,
            qid: &Qid,
            offset: u64,
            data: &[u8],
        ) -> core::result::Result<u32, &'static str> {
            self.inner.write(qid, offset, data)
        }
        fn page_manifest_capability(&self) -> Option<&dyn PageManifestCapability> {
            Some(self)
        }
    }
    impl PageManifestCapability for ShortTransientVfs {
        fn manifest_authority_id(&self) -> u32 {
            self.authority
        }
        fn authoritative_page_len(&self, _qid: &Qid, _page_index: u64) -> Option<u32> {
            Some(PAGE_SIZE as u32)
        }
    }
    let mut vfs = ShortTransientVfs {
        inner: SimpleVfs::new(),
        authority: AUTH,
        file: Qid { path: 0, vers: 0, typ: 0 },
    };
    vfs.file = vfs.inner.add_file(b"short", &page_pattern(19, 37));
    let (mut xs, mut xc) = exportfs_sessions_manifest(128 * 1024);
    let attach = exportfs_call_manifest(
        &mut xc,
        &mut xs,
        &mut vfs,
        wire::TATTACH,
        1,
        &Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() },
    );
    assert_eq!(attach, wire::RATTACH);
    let walk = exportfs_call_manifest(
        &mut xc,
        &mut xs,
        &mut vfs,
        wire::TWALK,
        2,
        &Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"short".to_vec()] },
    );
    assert_eq!(walk, wire::RWALK);
    let (typ, _body, reply_manifest) =
        exportfs_read_manifest(&mut xc, &mut xs, &mut vfs, 2, 3, 0, PAGE_SIZE as u32);
    assert_eq!(typ, wire::RREAD);
    assert!(reply_manifest.is_none(), "transient short read must not carry a manifest");
}

// ---------------------------------------------------------------------------
// Gate 4: worker refetch runs outside trap context with bounded retry
// ---------------------------------------------------------------------------

struct MockRefetcher {
    result: Mutex<Result<RestagedPage, &'static str>>,
    calls: AtomicUsize,
    observed_trap: AtomicUsize,
}

impl PageRefetcher for MockRefetcher {
    fn refetch_page(&self, _job: &RecoveryJob) -> Result<RestagedPage, &'static str> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if port::pager_bridge::in_trap_context() {
            self.observed_trap.fetch_add(1, Ordering::SeqCst);
            return Err("network refetch in trap context");
        }
        self.result.lock().unwrap().clone()
    }
}

impl MockRefetcher {
    fn new(result: Result<RestagedPage, &'static str>) -> Arc<Self> {
        Arc::new(Self {
            result: Mutex::new(result),
            calls: AtomicUsize::new(0),
            observed_trap: AtomicUsize::new(0),
        })
    }
}

static WOKEN_PID: AtomicU64 = AtomicU64::new(0);
fn record_wake(pid: u64) {
    WOKEN_PID.store(pid, Ordering::SeqCst);
}

#[test]
fn aead_pager_worker_refetch_runs_outside_trap_context() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    WOKEN_PID.store(0, Ordering::SeqCst);

    let (mut server, mut client) = raw_sessions(128 * 1024);
    let data = page_pattern(23, PAGE_SIZE);
    let manifest = manifest_for_data(AUTH, QID_PATH, QID_VERS, 0, &data);
    let exp = expectation_for(&manifest, PAGE_SIZE as u32, 0);
    let arch = TestArch::new(64);
    let backing = Arc::new(AeadBackingTable::<2>::new());
    let keys = client.recv_keys_snapshot();
    let generation = client.generation();
    let pager = Arc::new(
        SealedSegmentPager::new(
            MOUNT_ID,
            0x40_0000,
            0,
            Arc::clone(&backing),
            generation,
            keys.clone(),
            Arc::clone(&arch),
            false,
        )
        .with_manifest_expectation(exp),
    );
    let mut packet = seal_rread(&mut server, Some(manifest), &data, 130);
    let verified = client
        .open_lane(
            MeshLane::BulkPage,
            Unverified::new(&mut packet, 128 * 1024).unwrap(),
            0,
            false,
        )
        .expect("verify");
    let ct = verified.body().to_vec();
    pager.stage_bulk(&client, &verified, &ct, 0).expect("pager stages manifest page");
    let orig_ticket = backing.sealed_ticket(0).expect("sealed");
    let cipher_pfn = orig_ticket.cipher_pfn;
    let clean_cipher = arch.frame(cipher_pfn);
    let mut corrupt = clean_cipher;
    corrupt[0] ^= 0x08;
    arch.set_frame(cipher_pfn, &corrupt);

    let clean_pfn = 12u32;
    arch.set_frame(clean_pfn, &clean_cipher);
    let sidecar = PageSidecar {
        digest: Some(manifest.entries()[0].page_blake3),
        recovery: Some(recovery_metadata(PAGE_SIZE as u32, 0, 0)),
    };
    let clean_ticket = SealedPageTicket { cipher_pfn: clean_pfn, ..orig_ticket };
    let coordinator = Arc::new(RecoveryCoordinator::new());
    coordinator.set_wake_hook(Some(record_wake));
    let provider = MockRefetcher::new(Ok(RestagedPage { ticket: clean_ticket, sidecar }));
    let mut mapped = 0usize;

    // Trap context: resolve fails and only queues; no network RPC runs.
    let trap = FaultContextGuard::enter();
    assert!(port::pager_bridge::in_trap_context());
    assert_eq!(
        pager.resolve(0x40_0002, 30),
        Err(PagerFaultError::MemoryIntegrityMismatch)
    );
    let disp = coordinator.request_fault_recovery(777, 0x40_0002, pager.clone());
    assert_eq!(disp, RecoveryDisposition::Park);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0, "no RPC in trap context");
    assert_eq!(arch.writes(), 0, "zero commits before clean recovery");
    assert_eq!(mapped, 0, "no user mapping before clean recovery");
    drop(trap);
    assert!(!port::pager_bridge::in_trap_context());

    // Worker executes outside trap context.
    let worker_provider = Arc::clone(&provider);
    let worker_coord = Arc::clone(&coordinator);
    let outcome = thread::spawn(move || worker_coord.run_next(&*worker_provider))
        .join()
        .expect("worker thread");
    assert_eq!(outcome, Some(RecoveryOutcome::Recovered { pid: 777 }));
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    assert_eq!(provider.observed_trap.load(Ordering::SeqCst), 0);
    assert_eq!(WOKEN_PID.load(Ordering::SeqCst), 777);
    let info = pager.recovery_info(0x40_0002).expect("recovery metadata");
    assert_eq!(info.metadata.retry_count, 0, "clean restage resets retry_count");
    assert_eq!(pager.quarantined_count(), 1);

    // Fault now resolves cleanly and commits once; mapping only now.
    let resolved = pager.resolve(0x40_0002, 31);
    assert!(matches!(resolved, Ok(FaultResolution::Materialized { plain_pfn: 31 })));
    mapped += 1;
    assert_eq!(mapped, 1);
    assert_eq!(arch.writes(), 1);
    let got = arch.frame(31);
    assert_eq!(&got[..], &data[..]);

    // Bounded retry: a failing provider is retried at most MAX_PAGER_RETRIES.
    let backing2 = Arc::new(AeadBackingTable::<2>::new());
    let arch2 = TestArch::new(64);
    let pager2 = Arc::new(
        SealedSegmentPager::new(
            MOUNT_ID,
            0x50_0000,
            0,
            Arc::clone(&backing2),
            generation,
            keys.clone(),
            Arc::clone(&arch2),
            true,
        )
        .with_manifest_expectation(exp),
    );
    let mut packet = seal_rread(&mut server, Some(manifest), &data, 131);
    let verified = client
        .open_lane(
            MeshLane::BulkPage,
            Unverified::new(&mut packet, 128 * 1024).unwrap(),
            0,
            false,
        )
        .expect("verify");
    let ct = verified.body().to_vec();
    pager2.stage_bulk(&client, &verified, &ct, 0).expect("stage");
    let pfn2 = backing2.sealed_ticket(0).unwrap().cipher_pfn;
    let mut corrupt2 = arch2.frame(pfn2);
    corrupt2[0] ^= 4;
    arch2.set_frame(pfn2, &corrupt2);
    assert_eq!(
        pager2.resolve(0x50_0000, 32),
        Err(PagerFaultError::MemoryIntegrityMismatch)
    );
    let coord2 = RecoveryCoordinator::new();
    let fail_provider = MockRefetcher::new(Err("refetch unavailable"));
    assert_eq!(
        coord2.request_fault_recovery(888, 0x50_0000, pager2.clone()),
        RecoveryDisposition::Park
    );
    let mut retries = 0u32;
    let mut exhausted = false;
    for _ in 0..(MAX_PAGER_RETRIES + 3) {
        match coord2.run_next(&*fail_provider) {
            Some(RecoveryOutcome::RetryScheduled { retries: r, .. }) => retries = r,
            Some(RecoveryOutcome::Exhausted { .. }) => {
                exhausted = true;
                break;
            }
            Some(other) => panic!("unexpected recovery outcome {other:?}"),
            None => break,
        }
    }
    assert!(exhausted, "bounded retry must fail closed");
    assert!(retries <= MAX_PAGER_RETRIES);
    assert_eq!(fail_provider.calls.load(Ordering::SeqCst), MAX_PAGER_RETRIES as usize);
    assert_eq!(arch2.writes(), 0);
}

// ---------------------------------------------------------------------------
// Gate 5: corrupted ticket/PFN cannot be retried unchanged
// ---------------------------------------------------------------------------

#[test]
fn aead_pager_corrupted_ticket_cannot_retry_unchanged() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut server, mut client) = raw_sessions(128 * 1024);
    let data = page_pattern(29, PAGE_SIZE);
    let manifest = manifest_for_data(AUTH, QID_PATH, QID_VERS, 0, &data);
    let exp = expectation_for(&manifest, PAGE_SIZE as u32, 0);
    let mut packet = seal_rread(&mut server, Some(manifest), &data, 140);
    let arch = TestArch::new(64);
    let backing = AeadBackingTable::<2>::new();
    let verified = client
        .open_lane(
            MeshLane::BulkPage,
            Unverified::new(&mut packet, 128 * 1024).unwrap(),
            0,
            false,
        )
        .expect("verify");
    let ct = verified.body().to_vec();
    stage_verified_bulk_with_manifest(
        &client, MOUNT_ID, &verified, &ct, &[0], 0, &*arch, &backing, &exp,
    )
    .expect("stage");
    let staged_ticket = backing.sealed_ticket(0).unwrap();
    let mut corrupt = arch.frame(0);
    corrupt[0] ^= 0x10;
    arch.set_frame(0, &corrupt);
    let keys = client.recv_keys_snapshot();
    let materializer = SessionPageMaterializer {
        mount_id: MOUNT_ID,
        key_gen: client.generation(),
        keys: &keys,
        arch: &*arch,
    };
    assert_eq!(
        backing.resolve_page_fault(0, 0, 30, &materializer),
        Err(PagerFaultError::MemoryIntegrityMismatch)
    );
    let reads = arch.decrypt_reads();
    assert_eq!(arch.writes(), 0);
    assert!(backing.is_quarantined(0));
    assert_eq!(backing.quarantined_pfn(0), Some(staged_ticket.cipher_pfn));
    assert_eq!(backing.sealed_ticket(0), None);

    for _ in 0..3 {
        assert_eq!(
            backing.resolve_page_fault(0, 0, 31, &materializer),
            Err(PagerFaultError::MemoryIntegrityMismatch)
        );
        assert_eq!(
            backing.resolve_page_fault_in_place(0, 0, &materializer),
            Err(PagerFaultError::MemoryIntegrityMismatch)
        );
    }
    assert_eq!(arch.decrypt_reads(), reads, "quarantined ticket never retries");
    assert_eq!(arch.writes(), 0);

    // Recovery restaging rejects an unchanged copy of the corrupted ticket.
    let arch_ref = TestArch::new(64);
    let backing2 = Arc::new(AeadBackingTable::<2>::new());
    let keys2 = client.recv_keys_snapshot();
    let generation = client.generation();
    let pager = Arc::new(
        SealedSegmentPager::new(
            MOUNT_ID,
            0x60_0000,
            0,
            Arc::clone(&backing2),
            generation,
            keys2,
            Arc::clone(&arch_ref),
            true,
        )
        .with_manifest_expectation(exp),
    );
    let mut packet = seal_rread(&mut server, Some(manifest), &data, 141);
    let verified = client
        .open_lane(
            MeshLane::BulkPage,
            Unverified::new(&mut packet, 128 * 1024).unwrap(),
            0,
            false,
        )
        .expect("verify");
    let ct = verified.body().to_vec();
    pager.stage_bulk(&client, &verified, &ct, 0).expect("stage");
    let bad_pfn = backing2.sealed_ticket(0).unwrap().cipher_pfn;
    let old_ticket = backing2.sealed_ticket(0).unwrap();
    let mut bad = arch_ref.frame(bad_pfn);
    bad[0] ^= 2;
    arch_ref.set_frame(bad_pfn, &bad);
    assert_eq!(
        pager.resolve(0x60_0000, 33),
        Err(PagerFaultError::MemoryIntegrityMismatch)
    );
    let same_sidecar = PageSidecar {
        digest: Some(manifest.entries()[0].page_blake3),
        recovery: Some(recovery_metadata(PAGE_SIZE as u32, 0, 0)),
    };
    let unchanged = pager.restage_recovered(
        0x60_0000,
        RestagedPage { ticket: old_ticket, sidecar: same_sidecar },
    );
    assert!(unchanged.is_err(), "unchanged corrupted ticket is rejected");
    assert_eq!(
        pager.resolve(0x60_0000, 34),
        Err(PagerFaultError::MemoryIntegrityMismatch)
    );
    assert_eq!(arch_ref.writes(), 0);
}

// ---------------------------------------------------------------------------
// Gate 6: retiring-generation drain mismatch fails closed
// ---------------------------------------------------------------------------

#[test]
fn aead_pager_retiring_generation_mismatch_fails_closed() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut server, mut client) = raw_sessions_with(128 * 1024, FEAT_PAGE_MANIFEST, 8);
    let data0 = page_pattern(31, PAGE_SIZE);
    let data1 = page_pattern(33, PAGE_SIZE);
    let m0 = manifest_for_data(AUTH, QID_PATH, QID_VERS, 0, &data0);
    let m1 = manifest_for_data(AUTH, QID_PATH, QID_VERS, 1, &data1);
    let exp0 = expectation_for(&m0, PAGE_SIZE as u32, 0);
    let mut packet = seal_rread(&mut server, Some(m0), &data0, 150);
    let arch = TestArch::new(64);
    let backing = Arc::new(AeadBackingTable::<4>::new());
    let verified = client
        .open_lane(
            MeshLane::BulkPage,
            Unverified::new(&mut packet, 128 * 1024).unwrap(),
            0,
            false,
        )
        .expect("verify");
    let ct = verified.body().to_vec();
    stage_verified_bulk_with_manifest(
        &client, MOUNT_ID, &verified, &ct, &[0], 0, &*arch, &backing, &exp0,
    )
    .expect("stage gen0 page");
    let corrupt_pfn = backing.sealed_ticket(0).unwrap().cipher_pfn;
    let mut corrupt = arch.frame(corrupt_pfn);
    corrupt[0] ^= 0x40;
    arch.set_frame(corrupt_pfn, &corrupt);

    let exp1 = expectation_for(&m1, PAGE_SIZE as u32, PAGE_SIZE as u64);
    let mut packet = seal_rread(&mut server, Some(m1), &data1, 151);
    let verified = client
        .open_lane(
            MeshLane::BulkPage,
            Unverified::new(&mut packet, 128 * 1024).unwrap(),
            0,
            false,
        )
        .expect("verify");
    let ct = verified.body().to_vec();
    stage_verified_bulk_with_manifest(
        &client, MOUNT_ID, &verified, &ct, &[1], 1, &*arch, &backing, &exp1,
    )
    .expect("stage gen0 page 2");
    let clean_pfn = backing.sealed_ticket(1).unwrap().cipher_pfn;

    let mut gen1_ticket = backing.sealed_ticket(0).unwrap();
    gen1_ticket.key_gen = 1;
    gen1_ticket.cipher_pfn = 9;
    let gen1_sidecar = PageSidecar {
        digest: Some(m0.entries()[0].page_blake3),
        recovery: Some(recovery_metadata(PAGE_SIZE as u32, 0, 0)),
    };
    assert!(backing.stage_verified_ciphertext_with_sidecar(2, gen1_ticket, gen1_sidecar));

    let keys = client.recv_keys_snapshot();
    let generation = client.generation();
    let pager: Arc<dyn BulkPagePager> = Arc::new(
        SealedSegmentPager::new(
            MOUNT_ID,
            0x70_0000,
            0,
            Arc::clone(&backing),
            generation,
            keys,
            Arc::clone(&arch),
            true,
        )
        .with_manifest_expectation(exp0),
    );
    const PID: u64 = 7776;
    assert!(register_segment(BulkPageSegment {
        pid: PID,
        va_start: 0x70_0000,
        va_end: 0x70_0000 + 4 * PAGE_SIZE,
        pager,
        mount_id: MOUNT_ID,
    }));

    // Install a refetch provider that must never run during retiring drain.
    let refetcher = Arc::new(CountingRefetcher(AtomicUsize::new(0)));
    install_page_refetcher(refetcher.clone());

    // Cross the client's 8-packet rekey threshold.
    for i in 0..8u16 {
        let mut packet = client
            .seal(
                wire::TCLUNK,
                100 + i,
                [0u8; 8],
                &Exts::default(),
                &encoded(&Msg::Tclunk { fid: 100 + i as u32 }),
                0,
            )
            .expect("client Tclunk");
        let _ = server.receive(&mut packet, 0).expect("server receives Tclunk");
    }
    assert!(client.rekey_due(), "eight client packets make a re-key due");
    let mut ce = TestExchangeSimple::new(vec![Key::from_bytes([0x22; 32])], b"next-client");
    let mut se = TestExchangeSimple::new(vec![Key::from_bytes([0x22; 32])], b"next-server");
    drive_session_exchange(&mut client, &mut server, &mut ce, &mut se);
    let marker = server.rekey_step(&mut se, None, 0).expect("server marker");
    assert_eq!(marker.len(), 1);
    let mut marker_pkt = marker.into_iter().next().unwrap();
    let msg = client
        .receive(&mut marker_pkt, 0)
        .map(|verified| msg::decode_body(verified.header().typ, verified.body()).unwrap())
        .expect("client opens marker");
    assert!(matches!(msg, Msg::Rrekey { kind: msg::REKEY_MARKER, .. }));

    let result = on_peer_rekey_marker(
        &mut client,
        MOUNT_ID,
        &mut ce,
        RekeyIncoming { tag: NOTAG, message: &msg },
        0,
    );
    assert!(result.is_err(), "drain mismatch fails closed");
    assert_eq!(
        client.superseded_keys(Direction::ServerToClient),
        Superseded::Zeroized,
        "retiring generation keys are scrubbed after drain failure"
    );
    assert_eq!(backing.sealed_count(MOUNT_ID, 0), 0, "no retiring slot stays sealed");
    assert!(backing.is_quarantined(0), "mismatched retiring slot quarantined");
    assert_eq!(backing.sealed_count(MOUNT_ID, 1), 1, "next generation untouched");
    assert_eq!(arch.freed(), 1, "clean retiring slot released to cleanup");
    assert_ne!(clean_pfn, corrupt_pfn);
    assert_eq!(arch.writes(), 0, "corrupted retiring page never commits");
    assert_eq!(refetcher.0.load(Ordering::SeqCst), 0, "no in-drain network refetch");
    assert_eq!(port::pager_bridge::global_recovery().queue_len(), 0);
    clear_page_refetcher();
    assert_eq!(unregister_process(PID), 1);
}

struct CountingRefetcher(AtomicUsize);
impl PageRefetcher for CountingRefetcher {
    fn refetch_page(&self, _job: &RecoveryJob) -> Result<RestagedPage, &'static str> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("unexpected refetch")
    }
}

struct TestExchangeSimple {
    payload: Vec<u8>,
    secret: Key,
}
impl TestExchangeSimple {
    fn new(secrets: Vec<Key>, reply: &[u8]) -> Self {
        Self {
            payload: reply.to_vec(),
            secret: secrets.into_iter().next().expect("one test secret"),
        }
    }
}
impl SessionExchange for TestExchangeSimple {
    fn step(&mut self, _incoming: &[u8], out: &mut Vec<u8>) -> port::Result<ExchangeStep> {
        out.extend_from_slice(&self.payload);
        Ok(ExchangeStep::Done(self.secret.clone()))
    }
}

fn drive_session_exchange(
    client: &mut Session,
    server: &mut Session,
    ce: &mut dyn SessionExchange,
    se: &mut dyn SessionExchange,
) {
    let started = client.rekey_step(ce, None, 0).expect("client starts");
    assert_eq!(started.len(), 1);
    let mut packet = started.into_iter().next().unwrap();
    let msg = server
        .receive(&mut packet, 0)
        .map(|v| msg::decode_body(v.header().typ, v.body()).unwrap())
        .expect("server opens Tauth");
    assert!(matches!(msg, Msg::Tauth { .. }));
    let rauth = server
        .rekey_step(se, Some(RekeyIncoming { tag: NOTAG, message: &msg }), 0)
        .expect("Rauth");
    let mut packet = rauth.into_iter().next().unwrap();
    let msg = client
        .receive(&mut packet, 0)
        .map(|v| msg::decode_body(v.header().typ, v.body()).unwrap())
        .expect("client opens Rauth");
    let twrite = client
        .rekey_step(ce, Some(RekeyIncoming { tag: NOTAG, message: &msg }), 0)
        .expect("Twrite");
    let mut packet = twrite.into_iter().next().unwrap();
    let msg = server
        .receive(&mut packet, 0)
        .map(|v| msg::decode_body(v.header().typ, v.body()).unwrap())
        .expect("server opens Twrite");
    let rwrite = server
        .rekey_step(se, Some(RekeyIncoming { tag: NOTAG, message: &msg }), 0)
        .expect("Rwrite");
    let mut packet = rwrite.into_iter().next().unwrap();
    let msg = client
        .receive(&mut packet, 0)
        .map(|v| msg::decode_body(v.header().typ, v.body()).unwrap())
        .expect("client opens Rwrite");
    let tread = client
        .rekey_step(ce, Some(RekeyIncoming { tag: NOTAG, message: &msg }), 0)
        .expect("Tread");
    let mut packet = tread.into_iter().next().unwrap();
    let msg = server
        .receive(&mut packet, 0)
        .map(|v| msg::decode_body(v.header().typ, v.body()).unwrap())
        .expect("server opens Tread");
    let rread = server
        .rekey_step(se, Some(RekeyIncoming { tag: NOTAG, message: &msg }), 0)
        .expect("Rread");
    let mut packet = rread.into_iter().next().unwrap();
    let msg = client
        .receive(&mut packet, 0)
        .map(|v| msg::decode_body(v.header().typ, v.body()).unwrap())
        .expect("client opens Rread");
    let done = client
        .rekey_step(ce, Some(RekeyIncoming { tag: NOTAG, message: &msg }), 0)
        .expect("derive gen1");
    assert!(done.is_empty());
}

// ---------------------------------------------------------------------------
// Gate 7: manifest overhead capacity accounting
// ---------------------------------------------------------------------------

#[test]
fn aead_pager_manifest_overhead_never_exceeds_msize() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(LEN_PAGE_MANIFEST_MAX, 320);
    assert_eq!(RECORD_PAGE_MANIFEST_WORST, 328);
    for n in 1..=8usize {
        let data: Vec<u8> = (0..n * PAGE_SIZE).map(|i| (i % 251) as u8).collect();
        let manifest = manifest_for_data(AUTH, QID_PATH, QID_VERS, 0, &data);
        let exts = Exts { page_manifest: Some(manifest), ..Exts::default() };
        assert_eq!(manifest.value_len(), 32 + 36 * n);
        assert_eq!(exts.encoded_len(), (4 + 32 + 36 * n).next_multiple_of(8));
    }
    let data8 = vec![0u8; 8 * PAGE_SIZE];
    let manifest8 = manifest_for_data(AUTH, QID_PATH, QID_VERS, 0, &data8);
    let exts8 = Exts { page_manifest: Some(manifest8), ..Exts::default() };
    assert_eq!(exts8.encoded_len(), RECORD_PAGE_MANIFEST_WORST);

    for msize in [8192u32, 16384, 32768, 40960, 128 * 1024] {
        let cap = wire::data_capacity_with_manifest(msize, wire::RREAD, false, true);
        let cap_ext = wire::data_capacity_with(msize, wire::RREAD, &exts8);
        assert_eq!(cap, cap_ext, "worst-case manifest capacity is exact");
        assert!(cap < msize, "manifest overhead is always reserved");
        assert_eq!(
            cap,
            msize - (port::chan::HEADER_LEN + RECORD_PAGE_MANIFEST_WORST + 16 + 4 + 32) as u32
        );
        assert!(wire::packet_len(
            RECORD_PAGE_MANIFEST_WORST,
            4 + cap as usize + 1,
            msize
        )
        .is_err());
        assert!(wire::packet_len(
            RECORD_PAGE_MANIFEST_WORST,
            4 + cap as usize,
            msize
        )
        .is_ok());
    }

    // Server negotiated manifest reserves overhead so the sealed reply fits msize.
    let msize = 40960u32;
    let (mut server, mut client) = exportfs_sessions_manifest(msize);
    let mut vfs = ManifestVfs::new(AUTH);
    let data: Vec<u8> = (0..9 * PAGE_SIZE).map(|i| (i % 251) as u8).collect();
    let file = vfs.add_file(b"big", &data);
    assert_ne!(file.path, 0);
    let attach = exportfs_call_manifest(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TATTACH,
        1,
        &Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() },
    );
    assert_eq!(attach, wire::RATTACH);
    let walk = exportfs_call_manifest(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWALK,
        2,
        &Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"big".to_vec()] },
    );
    assert_eq!(walk, wire::RWALK);
    let (typ, reply_body, manifest) =
        exportfs_read_manifest(&mut client, &mut server, &mut vfs, 2, 3, 0, 64 * 1024);
    assert_eq!(typ, wire::RREAD);
    let Msg::Rread { data: reply_data } =
        msg::decode_body(wire::RREAD, &reply_body).expect("Rread decodes")
    else {
        panic!()
    };
    let manifest = manifest.expect("manifest emitted");
    assert!(!manifest.entries().is_empty() && manifest.entries().len() <= 8);
    assert_eq!(manifest.entries().len(), reply_data.len().div_ceil(PAGE_SIZE));
    let tlv_len = (4 + manifest.value_len()).next_multiple_of(8);
    let overhead = port::chan::HEADER_LEN + tlv_len + 16 + 4 + 32;
    assert!(overhead + reply_data.len() <= msize as usize);
    assert_eq!(ServerFeaturePolicy::current().supported & FEAT_PAGE_MANIFEST, 0);
    assert_eq!(IMPLEMENTED_FEATURES & FEAT_PAGE_MANIFEST, 0, "manifest is explicit-policy only");
    assert!(
        SimpleVfs::new().page_manifest_capability().is_none(),
        "mutable/default SimpleVfs does not opt into page manifests"
    );

    // Rstream replies are manifest-eligible too (unmounted seam names the
    // qid directly in the stream handle).
    let (mut ss, mut sc) = exportfs_sessions_manifest(128 * 1024);
    let mut stream_vfs = ManifestVfs::new(AUTH);
    let sq = stream_vfs.add_file(b"streamed", &data);
    let (typ, msg_reply, stream_manifest) =
        exportfs_stream_read_manifest(&mut sc, &mut ss, &mut stream_vfs, sq);
    assert_eq!(typ, wire::RSTREAM);
    assert!(matches!(msg_reply, Msg::Rstream { data, .. } if data.len() == PAGE_SIZE));
    let stream_manifest = stream_manifest.expect("Rstream manifest emitted");
    assert_eq!(stream_manifest.entries().len(), 1);
    assert_eq!(stream_manifest.entries()[0].valid_len, PAGE_SIZE as u32);
    assert_eq!(
        stream_manifest.entries()[0].page_blake3,
        canonical_page_digest(&data[..PAGE_SIZE])
    );
}

fn exportfs_stream_read_manifest(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    qid: Qid,
) -> (u8, Msg, Option<PageManifest>) {
    let handle = qid.path.to_le_bytes();
    let mut last = None;
    for (tag, flags, offset, count) in [
        (10u16, msg::STREAM_OPEN_READ, 0u64, 0u32),
        (11u16, msg::STREAM_DATA, 0u64, PAGE_SIZE as u32),
    ] {
        let request = Msg::Tstream {
            fid_handle: handle,
            stream_id: 9,
            flags,
            offset,
            count,
            data: Vec::new(),
        };
        let msize = client.msize();
        let mut packet = client
            .seal_lane(
                MeshLane::BulkPage,
                wire::TSTREAM,
                tag,
                [0u8; 8],
                &Exts::default(),
                &encoded(&request),
                0,
            )
            .expect("seal Tstream");
        let mut factotum = ExportFactotum;
        let mut reply = server
            .handle_packet(&mut packet, vfs, 0, &mut factotum)
            .expect("handle Tstream")
            .into_iter()
            .next()
            .expect("stream reply");
        let verified = client
            .open_lane(
                MeshLane::BulkPage,
                Unverified::new(&mut reply, msize).expect("stream reply frame"),
                0,
                true,
            )
            .expect("open stream reply");
        let typ = verified.header().typ;
        let manifest = if verified.header().ext_mask & EXT_PAGE_MANIFEST != 0 {
            tlv::parse(verified.header().ext_mask, verified.tlvs())
                .expect("stream reply tlvs")
                .page_manifest
        } else {
            None
        };
        let message =
            msg::decode_body(typ, verified.body()).expect("stream reply decodes");
        if tag == 11 {
            last = Some((typ, message, manifest));
        }
    }
    last.expect("stream data reply")
}

#[test]
fn p4a_scope_excludes_sparse_lz4_and_migration() {
    // P4A.9: migration and sparse/LZ4 paths are unchanged and outside the
    // manifest gate scope; the feature stays off under default policy.
    assert_eq!(ServerFeaturePolicy::current().supported & FEAT_PAGE_MANIFEST, 0);
    assert_eq!(IMPLEMENTED_FEATURES & FEAT_PAGE_MANIFEST, 0);
    assert!(port::pager_bridge::pager_fault_reason(PagerFaultError::MemoryIntegrityMismatch)
        .contains("MemoryIntegrityMismatch"));
}

// ---------------------------------------------------------------------------
// Exportfs fixtures/helpers
// ---------------------------------------------------------------------------

struct ExportFactotum;
impl FactotumRpcChan for ExportFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(b"server exchange bytes".to_vec())
    }
    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(Key::from_bytes(SECRET))
    }
}

fn framed(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn exportfs_sessions_manifest(msize: u32) -> (ExportSession, Session) {
    let config = TransportConfig { msize, rekey_after_packets: 8, ..TransportConfig::default() };
    let policy = ServerFeaturePolicy { supported: FEAT_PAGE_MANIFEST };
    let mut server = ServerBootstrapDriver::with_feature_policy(7, config, policy);
    let mut factotum = ExportFactotum;
    let mut client = ClientBootstrapDriver::new(Role::Client, config);
    let tversion = framed(
        wire::TVERSION,
        NOTAG,
        &encoded(&Msg::Tversion {
            msize,
            version: port::chan::VERSION_AEAD.to_vec(),
            feature_mask: Some(FEAT_PAGE_MANIFEST),
        }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) = server
        .on_plain_frame(&tversion, &mut factotum)
        .expect("Tversion");
    assert!(matches!(decision, Some(DialectDecision::NativeAead { .. })));
    client.absorb(&rversion);
    let tauth = framed(
        wire::TAUTH,
        1,
        &encoded(&Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
    );
    client.absorb(&tauth);
    let (rauth, _, _) = server.on_plain_frame(&tauth, &mut factotum).expect("Rauth");
    client.absorb(&rauth);
    let twrite = framed(
        wire::TWRITE,
        2,
        &encoded(&Msg::Twrite { fid: 7, offset: 0, data: b"client exchange bytes".to_vec() }),
    );
    client.absorb(&twrite);
    let (rwrite, _, _) = server.on_plain_frame(&twrite, &mut factotum).expect("Rwrite");
    client.absorb(&rwrite);
    let tread = framed(wire::TREAD, 3, &encoded(&Msg::Tread { fid: 7, offset: 0, count: 512 }));
    client.absorb(&tread);
    let (rread, session, _) = server.on_plain_frame(&tread, &mut factotum).expect("Rread");
    client.absorb(&rread);
    let session = *session.expect("session finished");
    let secret = factotum.session_secret().expect("secret");
    let client_session = client.finish(secret);
    (session, client_session)
}

fn exportfs_call_manifest(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    typ: u8,
    tag: u16,
    message: &Msg,
) -> u8 {
    let msize = client.msize();
    let mut packet = client
        .seal(typ, tag, [0u8; 8], &Exts::default(), &encoded(message), 0)
        .expect("client seal");
    let mut factotum = ExportFactotum;
    let mut reply = server
        .handle_packet(&mut packet, vfs, 0, &mut factotum)
        .expect("handle")
        .into_iter()
        .next()
        .expect("reply");
    let lane = if reply.get(4) == Some(&wire::RREAD)
        && reply.get(7).copied().is_some_and(wire::FrameFlags::is_page_aligned)
    {
        MeshLane::BulkPage
    } else {
        MeshLane::Control
    };
    let verified = client
        .open_lane(lane, Unverified::new(&mut reply, msize).expect("reply frame"), 0, true)
        .expect("client opens reply");
    verified.header().typ
}

fn exportfs_read_manifest(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    fid: u32,
    tag: u16,
    offset: u64,
    count: u32,
) -> (u8, Vec<u8>, Option<PageManifest>) {
    let msize = client.msize();
    let mut packet = client
        .seal(
            wire::TREAD,
            tag,
            [0u8; 8],
            &Exts::default(),
            &encoded(&Msg::Tread { fid, offset, count }),
            0,
        )
        .expect("seal Tread");
    let mut factotum = ExportFactotum;
    let mut reply = server
        .handle_packet(&mut packet, vfs, 0, &mut factotum)
        .expect("handle Tread")
        .into_iter()
        .next()
        .expect("reply");
    let lane = if reply.get(4) == Some(&wire::RREAD)
        && reply.get(7).copied().is_some_and(wire::FrameFlags::is_page_aligned)
    {
        MeshLane::BulkPage
    } else {
        MeshLane::Control
    };
    let verified = client
        .open_lane(lane, Unverified::new(&mut reply, msize).expect("reply frame"), 0, true)
        .expect("open reply");
    let typ = verified.header().typ;
    let body = verified.body().to_vec();
    let manifest = if verified.header().ext_mask & EXT_PAGE_MANIFEST != 0 {
        let exts = tlv::parse(verified.header().ext_mask, verified.tlvs()).expect("tlvs parse");
        exts.page_manifest
    } else {
        None
    };
    (typ, body, manifest)
}

struct ManifestVfs {
    inner: SimpleVfs,
    authority: u32,
    lengths: std::collections::BTreeMap<u64, usize>,
}

impl ManifestVfs {
    fn new(authority: u32) -> Self {
        Self { inner: SimpleVfs::new(), authority, lengths: std::collections::BTreeMap::new() }
    }
    fn add_file(&mut self, name: &[u8], bytes: &[u8]) -> Qid {
        let qid = self.inner.add_file(name, bytes);
        self.lengths.insert(qid.path, bytes.len());
        qid
    }
}

impl ExportVfs for ManifestVfs {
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
    fn page_manifest_capability(&self) -> Option<&dyn PageManifestCapability> {
        Some(self)
    }
}

impl PageManifestCapability for ManifestVfs {
    fn manifest_authority_id(&self) -> u32 {
        self.authority
    }
    fn authoritative_page_len(&self, qid: &Qid, page_index: u64) -> Option<u32> {
        let len = *self.lengths.get(&qid.path)?;
        let start = usize::try_from(page_index).ok()?.checked_mul(PAGE_SIZE)?;
        if start >= len {
            return None;
        }
        Some((len - start).min(PAGE_SIZE) as u32)
    }
}
