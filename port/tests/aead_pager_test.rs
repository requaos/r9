//! The sealed-frame demand-pager pins (DIST-16, plan 06-14; §15.C pins 6
//! and 7):
//!
//! - `aead_pager_smp_rfstack_contended_fault_decrypts_once` — many
//!   `RFMEM | RFSTACK` threads faulting on one sealed ticket run the
//!   ChaCha20 XOR exactly once through the `EMPTY -> SEALED -> DECRYPTING
//!   -> RESIDENT` CAS.
//! - `aead_pager_rekey_marker_drains_retiring_generation_frames` — 16
//!   unfaulted `BulkPage` frames staged under generation 0 survive an
//!   in-band marker cutover to generation 1: the retiring-generation drain
//!   runs before generation 0's RX keys are scrubbed.

mod common;

use std::sync::Arc;
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crypto::key::Key;
use crypto::lane::{LaneKeys, MeshLane};
use crypto::page::chacha20_xor;
use crypto::session::Direction;
use ds::aead_pager::{
    AeadBackingTable, FaultResolution, PagerFaultError, SealedFrameMaterializer, SealedPageTicket,
    PAGE_SIZE,
};
use port::chan::msg::{self, Msg};
use port::chan::transport::{RekeyIncoming, SessionExchange, Superseded, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::NOTAG;
use port::pager_bridge::{
    ArchFaultCommit, IngressFrameSink, SessionPageMaterializer, stage_verified_bulk,
};

use common::aead_link::{
    AeadLink, ClientEnd, ServerEnd, TestExchange, connect_with_kept_config,
};

const SECRET: [u8; 32] = [0xa5; 32];
const MOUNT_ID: u16 = 7;

// ---------------------------------------------------------------------------
// Pin 6: SMP contention on one sealed ticket
// ---------------------------------------------------------------------------

/// Counts the materializer's calls and runs a real ChaCha20 XOR on each.
struct CountingMaterializer {
    decrypts: AtomicUsize,
}

impl SealedFrameMaterializer for CountingMaterializer {
    fn materialize_page(
        &self,
        ticket: &SealedPageTicket,
        _dst_pfn: u32,
        _hot_cache_line: usize,
    ) -> Result<(), PagerFaultError> {
        let mut page = [0u8; PAGE_SIZE];
        // RFC 9200 §6.2: page i starts at ChaCha20 block 1 + 64 * i.
        chacha20_xor(&[0x33; 32], &[0x44; 12], 1 + 64 * ticket.pkt_page_idx, &mut page)
            .map_err(|_| PagerFaultError::FrameAllocFailed)?;
        self.decrypts.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn aead_pager_smp_rfstack_contended_fault_decrypts_once() {
    // The host mirror of the in-guest `RFMEM | RFSTACK` probe: many threads
    // share one address space and fault on the same unmapped vpage at once.
    const THREADS: usize = 8;
    let backing: Arc<AeadBackingTable<16>> = Arc::new(AeadBackingTable::new());
    let materializer = Arc::new(CountingMaterializer { decrypts: AtomicUsize::new(0) });
    assert!(
        backing.stage_verified_ciphertext(
            0,
            SealedPageTicket {
                mount_id: MOUNT_ID,
                lane_id: MeshLane::BulkPage as u8,
                flags: 0,
                key_gen: 0,
                packet_seq: 9,
                pkt_page_idx: 3,
                cipher_pfn: 40,
            },
        ),
        "the first staging of an empty slot wins"
    );

    let barrier = Arc::new(Barrier::new(THREADS));
    let mut winners = Vec::with_capacity(THREADS);
    let mut handles = Vec::with_capacity(THREADS);
    for i in 0..THREADS {
        let backing = Arc::clone(&backing);
        let materializer = Arc::clone(&materializer);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            let fault_va = 0x4000 + i * 64;
            loop {
                match backing.resolve_page_fault(0, fault_va, 100 + i as u32, &*materializer) {
                    Ok(res) => return res,
                    Err(PagerFaultError::ContendedRetry) => continue,
                    Err(e) => panic!("unexpected fault error: {e:?}"),
                }
            }
        }));
    }
    for h in handles {
        winners.push(h.join().expect("a faulting thread does not panic"));
    }

    assert_eq!(
        materializer.decrypts.load(Ordering::SeqCst),
        1,
        "ChaCha20 runs strictly once for one sealed ticket under contention"
    );
    let plain_pfn = match winners[0] {
        FaultResolution::Materialized { plain_pfn } => plain_pfn,
        FaultResolution::AlreadyResident { plain_pfn } => plain_pfn,
    };
    for winner in &winners {
        let seen = match winner {
            FaultResolution::Materialized { plain_pfn } => *plain_pfn,
            FaultResolution::AlreadyResident { plain_pfn } => *plain_pfn,
        };
        assert_eq!(seen, plain_pfn, "every contender resolves to the one materialized frame");
    }
    let after = backing
        .resolve_page_fault(0, 0x4000, 999, &*materializer)
        .expect("a resident page resolves");
    assert_eq!(
        after,
        FaultResolution::AlreadyResident { plain_pfn },
        "the slot is RESIDENT after the race"
    );
    assert_eq!(
        materializer.decrypts.load(Ordering::SeqCst),
        1,
        "a resident slot never re-decrypts"
    );
}

// ---------------------------------------------------------------------------
// Pin 7: retiring-generation drain before the RX key scrub
// ---------------------------------------------------------------------------

/// A page-frame pool that plays the DMA destination of the NIC.
struct FramePool {
    frames: std::sync::Mutex<Vec<[u8; PAGE_SIZE]>>,
}

impl FramePool {
    fn new(count: usize) -> Self {
        Self { frames: std::sync::Mutex::new(vec![[0u8; PAGE_SIZE]; count]) }
    }

    fn write(&self, pfn: u32, page: &[u8]) {
        self.frames
            .lock()
            .expect("pool")
            .get_mut(pfn as usize)
            .expect("frame")
            .copy_from_slice(page);
    }

    fn read(&self, pfn: u32) -> [u8; PAGE_SIZE] {
        self.frames.lock().expect("pool")[pfn as usize]
    }
}

impl IngressFrameSink for FramePool {
    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE]) {
        self.write(cipher_pfn, page);
    }
}

impl ArchFaultCommit for FramePool {
    fn read_cipher_frame(&self, cipher_pfn: u32, out_4k: &mut [u8; PAGE_SIZE]) {
        *out_4k = self.read(cipher_pfn);
    }

    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE]) {
        self.write(cipher_pfn, page);
    }

    fn commit_dual_path_and_scrub(
        &self,
        dst_pfn: u32,
        plain_4k: &[u8; PAGE_SIZE],
        _hot_cache_line: usize,
    ) {
        self.write(dst_pfn, plain_4k);
    }
}

/// Materializes a sealed page out of the pool under a key snapshot.
struct PoolMaterializer<'a> {
    pool: &'a FramePool,
    keys: [LaneKeys; MeshLane::COUNT],
    decrypted: Arc<AtomicUsize>,
}

impl SealedFrameMaterializer for PoolMaterializer<'_> {
    fn materialize_page(
        &self,
        ticket: &SealedPageTicket,
        dst_pfn: u32,
        hot_cache_line: usize,
    ) -> Result<(), PagerFaultError> {
        let materializer = SessionPageMaterializer {
            mount_id: ticket.mount_id,
            key_gen: ticket.key_gen,
            keys: &self.keys,
            arch: self.pool,
        };
        materializer.materialize_page(ticket, dst_pfn, hot_cache_line)?;
        self.decrypted.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// The original plaintext of page `i`.
fn page_fill(i: usize) -> [u8; PAGE_SIZE] {
    let mut page = [0u8; PAGE_SIZE];
    for (j, byte) in page.iter_mut().enumerate() {
        *byte = (i as u8).wrapping_mul(31).wrapping_add((j % 251) as u8);
    }
    page
}

fn rread_body(pages: &[[u8; PAGE_SIZE]]) -> Vec<u8> {
    let msg = Msg::Rread { data: pages.concat() };
    let mut body = Vec::new();
    msg::encode_body(&msg, &mut body).expect("the Rread encodes padded");
    assert_eq!(body.len(), 4 + pages.len() * PAGE_SIZE, "count plus whole pages");
    body
}

/// Run the in-band exchange to the point where both ends hold generation 1's
/// keys (the client's threshold has fired).
fn drive_exchange(
    client: &mut ClientEnd,
    server: &mut ServerEnd,
    ce: &mut dyn SessionExchange,
    se: &mut dyn SessionExchange,
    now: u64,
) {
    let started = client.rekey(ce, None, now).expect("the client starts the exchange");
    assert_eq!(started.len(), 1, "the client sends Tauth sealed");
    let msg = server.recv().expect("the server opens the sealed Tauth");
    assert!(matches!(msg, Msg::Tauth { .. }));
    let rauth = server.rekey(se, Some(&msg), now).expect("the server answers Rauth");
    assert_eq!(rauth.len(), 1);

    let msg = client.recv().expect("the client opens the sealed Rauth");
    assert!(matches!(msg, Msg::Rauth { .. }));
    let twrite = client.rekey(ce, Some(&msg), now).expect("the client sends Twrite");
    assert_eq!(twrite.len(), 1);

    let msg = server.recv().expect("the server opens the sealed Twrite");
    assert!(matches!(msg, Msg::Twrite { .. }));
    let rwrite = server.rekey(se, Some(&msg), now).expect("the server answers Rwrite");
    assert_eq!(rwrite.len(), 1);

    let msg = client.recv().expect("the client opens the sealed Rwrite");
    assert!(matches!(msg, Msg::Rwrite { .. }));
    let tread = client.rekey(ce, Some(&msg), now).expect("the client sends Tread");
    assert_eq!(tread.len(), 1);

    let msg = server.recv().expect("the server opens the sealed Tread");
    assert!(matches!(msg, Msg::Tread { .. }));
    let rread = server.rekey(se, Some(&msg), now).expect("the server answers Rread");
    assert_eq!(rread.len(), 1);

    let msg = client.recv().expect("the client opens the sealed Rread");
    assert!(matches!(msg, Msg::Rread { .. }));
    let done = client.rekey(ce, Some(&msg), now).expect("the client derives generation 1");
    assert!(done.is_empty(), "deriving keys sends nothing by itself");
}

#[test]
fn aead_pager_rekey_marker_drains_retiring_generation_frames() {
    let config = TransportConfig {
        msize: 128 * 1024,
        rekey_after_packets: 8,
        ..TransportConfig::default()
    };
    let (mut client, mut server) = {
        let mut ce = TestExchange::with_payload(vec![Key::from_bytes(SECRET)], b"client".to_vec());
        let mut se = TestExchange::with_payload(vec![Key::from_bytes(SECRET)], b"server".to_vec());
        connect_with_kept_config(AeadLink::new(), &mut ce, &mut se, config)
    };

    // 16 server-to-client BulkPage frames under generation 0.
    let original: Vec<[u8; PAGE_SIZE]> = (0..16).map(page_fill).collect();
    let body = rread_body(&original);
    let packet = server
        .session
        .seal_lane(MeshLane::BulkPage, wire::RREAD, 5, [0u8; 8], &Default::default(), &body, 0)
        .expect("the server seals the bulk Rread");
    let pool = FramePool::new(16);
    let backing = Arc::new(AeadBackingTable::<32>::new());
    let counted = Arc::new(AtomicUsize::new(0));
    let mut received = packet;
    {
        let unverified =
            Unverified::new(&mut received, client.session.msize()).expect("the bulk packet is bounded");
        let verified = client
            .session
            .open_lane(MeshLane::BulkPage, unverified, 0, false)
            .expect("the bulk packet verifies without decrypting");
        assert_eq!(verified.header().typ, wire::RREAD);
        assert!(
            wire::FrameFlags::is_page_aligned(verified.header().flags),
            "a data Rread is PAGE_ALIGNED"
        );
        let ciphertext = verified.body().to_vec();
        let pfns: Vec<u32> = (0..16u32).collect();
        let staged = stage_verified_bulk(
            &client.session,
            MOUNT_ID,
            &verified,
            &ciphertext,
            &pfns,
            0,
            &pool,
            &backing,
        )
        .expect("the verified ciphertext stages");
        assert_eq!(staged.pages, 16);
        assert_eq!(staged.data_len(), 16 * PAGE_SIZE as u32);
        assert!(!backing.is_draining());
        assert_eq!(backing.sealed_count(MOUNT_ID, 0), 16, "nothing decrypts on RX");
    }

    // Cross the generation-0 threshold (8 packets) and derive generation 1.
    for i in 0..8u16 {
        let mut body = Vec::new();
        msg::encode_body(&Msg::Tclunk { fid: 100 + i as u32 }, &mut body).expect("Tclunk");
        client
            .send(wire::TCLUNK, 100 + i, [0u8; 8], &Default::default(), &body)
            .expect("a client control packet");
        let reply = server.recv().expect("the server opens the client packet");
        assert!(matches!(reply, Msg::Tclunk { .. }));
    }
    assert!(client.session.rekey_due(), "eight client packets make a re-key due");
    let mut client_exchange =
        TestExchange::with_payload(vec![Key::from_bytes([0x22; 32])], b"next-client".to_vec());
    let mut server_exchange =
        TestExchange::with_payload(vec![Key::from_bytes([0x22; 32])], b"next-server".to_vec());
    drive_exchange(&mut client, &mut server, &mut client_exchange, &mut server_exchange, 0);

    // The server's in-band marker retires the client's generation-0 RX keys.
    let marker = server.rekey(&mut server_exchange, None, 0).expect("the server sends its marker");
    assert_eq!(marker.len(), 1, "one marker packet");
    assert_eq!(marker[0][4], wire::RREKEY, "the server's marker is an Rrekey");
    let msg = client.recv().expect("the client opens the marker");
    assert!(matches!(msg, Msg::Rrekey { kind: msg::REKEY_MARKER, .. }));

    // The drain runs inside the transport cutover, with the retiring
    // generation's own lane keys, before they are zeroized.
    let pool_ref = &pool;
    let counted_ref = Arc::clone(&counted);
    client
        .session
        .rekey_step_with_drain(
            &mut client_exchange,
            Some(RekeyIncoming { tag: NOTAG, message: &msg }),
            0,
            &mut |generation, keys| {
                assert_eq!(generation, 0, "the drain names the retiring generation");
                assert_eq!(
                    keys[MeshLane::BulkPage as usize].is_zeroized(),
                    false,
                    "the keys are live while the drain runs"
                );
                let materializer = PoolMaterializer {
                    pool: pool_ref,
                    keys: [
                        keys[0].clone(),
                        keys[1].clone(),
                        keys[2].clone(),
                    ],
                    decrypted: Arc::clone(&counted_ref),
                };
                backing
                    .materialize_retiring_generation(MOUNT_ID, generation, &materializer)
                    .map(|n| assert_eq!(n, 16, "all 16 unfaulted pages materialize"))
                    .map_err(|_| port::chan::transport::Closed)
            },
        )
        .expect("the marker cutover drains before the scrub");

    assert_eq!(counted.load(Ordering::SeqCst), 16, "one decryption per staged page");
    for i in 0..16 {
        assert_eq!(
            pool.read(i as u32),
            original[i],
            "page {i} survives the drain byte-for-byte"
        );
    }
    assert_eq!(backing.sealed_count(MOUNT_ID, 0), 0, "no gen-0 frame stays sealed");
    assert_eq!(
        client.session.superseded_keys(Direction::ServerToClient),
        Superseded::Zeroized,
        "generation 0's RX keys are scrubbed after the drain"
    );
    assert_eq!(client.session.generation(), 1, "the client cut over to generation 1");
}
