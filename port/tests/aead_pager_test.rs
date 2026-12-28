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
use std::sync::{Barrier, Once};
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
use port::chan::tlv::Exts;
use port::chan::transport::{
    RekeyIncoming, Role, Session, SessionExchange, Superseded, TransportConfig,
};
use port::chan::wire::{self, Unverified};
use port::chan::NOTAG;
use port::devmnt::{ClientBootstrapDriver, FactotumRpcChan, MntAuthError, on_peer_rekey_marker};
use port::exportfs::{DialectDecision, ExportSession, ExportVfs, ServerBootstrapDriver, SimpleVfs};
use port::pager_bridge::{
    ArchFaultCommit, BulkPagePager, BulkPageSegment, IngressFrameSink, SealedSegmentPager,
    SessionPageMaterializer, register_segment, stage_verified_bulk, unregister_process,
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
                valid_len: PAGE_SIZE as u16,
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
    msg::encode_body(&msg, &mut body).expect("the Rread encodes");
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

// ---------------------------------------------------------------------------
// Pin 8 follow-up: exportfs BulkPage Rread -> sealed exec staging -> fault
// ---------------------------------------------------------------------------

/// The server-side factotum seam the exportfs bootstrap driver asks for.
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

fn encoded(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("the message encodes");
    out
}

/// Establish the exportfs/client sealed session with a small re-key threshold.
fn exportfs_sessions() -> (ExportSession, Session) {
    let config = TransportConfig {
        msize: 128 * 1024,
        rekey_after_packets: 8,
        ..TransportConfig::default()
    };
    let mut server = ServerBootstrapDriver::new(7, config);
    let mut factotum = ExportFactotum;
    let mut client = ClientBootstrapDriver::new(Role::Client, config);

    let tversion = framed(
        wire::TVERSION,
        NOTAG,
        &encoded(&Msg::Tversion { msize: 8192, version: port::chan::VERSION_AEAD.to_vec(), feature_mask: None }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) = server
        .on_plain_frame(&tversion, &mut factotum)
        .expect("the server answers Tversion");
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
    let session = *session.expect("the final Tread finishes the session");
    let secret = factotum.session_secret().expect("the factotum secret");
    let client_session = client.finish(secret);
    (session, client_session)
}

/// One ordinary (Control-lane) request/reply pair through exportfs.
fn exportfs_rpc(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut SimpleVfs,
    typ: u8,
    tag: u16,
    message: &Msg,
) -> Msg {
    let mut packet = client
        .seal(typ, tag, [0u8; 8], &Exts::default(), &encoded(message), 0)
        .expect("the client seals");
    let replies = server
        .handle_packet(&mut packet, vfs, 0, &mut ExportFactotum)
        .expect("the server handles");
    let mut reply = replies.into_iter().next().expect("the server replies");
    let verified = client
        .open(Unverified::new(&mut reply, 8192).expect("the reply frames"), 0)
        .expect("the client opens the reply");
    msg::decode_body(verified.header().typ, verified.body()).expect("the reply decodes")
}

/// One page-aligned `Tread` reply, asserted to be sealed on BulkPage.
fn exportfs_bulk_read(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut SimpleVfs,
    fid: u32,
    tag: u16,
    offset: u64,
) -> Vec<u8> {
    let mut packet = client
        .seal(
            wire::TREAD,
            tag,
            [0u8; 8],
            &Exts::default(),
            &encoded(&Msg::Tread { fid, offset, count: PAGE_SIZE as u32 }),
            0,
        )
        .expect("the client seals the bulk Tread");
    let replies = server
        .handle_packet(&mut packet, vfs, 0, &mut ExportFactotum)
        .expect("the server handles the bulk Tread");
    let reply = replies.into_iter().next().expect("the server replies");
    assert_eq!(reply[4], wire::RREAD);
    assert!(
        wire::FrameFlags::is_page_aligned(reply[7]),
        "the exportfs Rread is PAGE_ALIGNED"
    );
    reply
}

/// A frame pool that grows on allocation and counts decrypts/commit calls.
#[derive(Clone)]
struct SharedFramePool {
    frames: Arc<std::sync::Mutex<Vec<[u8; PAGE_SIZE]>>>,
    decrypts: Arc<AtomicUsize>,
    freed: Arc<AtomicUsize>,
}

impl SharedFramePool {
    fn new() -> Self {
        Self {
            frames: Arc::new(std::sync::Mutex::new(Vec::new())),
            decrypts: Arc::new(AtomicUsize::new(0)),
            freed: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn frame(&self, pfn: u32) -> [u8; PAGE_SIZE] {
        self.frames.lock().expect("pool")[pfn as usize]
    }

    fn decrypts(&self) -> usize {
        self.decrypts.load(Ordering::SeqCst)
    }

    fn freed_count(&self) -> usize {
        self.freed.load(Ordering::SeqCst)
    }
}

impl IngressFrameSink for SharedFramePool {
    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE]) {
        self.frames.lock().expect("pool")[cipher_pfn as usize].copy_from_slice(page);
    }
}

impl ArchFaultCommit for SharedFramePool {
    fn read_cipher_frame(&self, cipher_pfn: u32, out_4k: &mut [u8; PAGE_SIZE]) {
        *out_4k = self.frame(cipher_pfn);
    }

    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE]) {
        <Self as IngressFrameSink>::write_cipher_frame(self, cipher_pfn, page);
    }

    fn commit_dual_path_and_scrub(
        &self,
        dst_pfn: u32,
        plain_4k: &[u8; PAGE_SIZE],
        _hot_cache_line: usize,
    ) {
        self.decrypts.fetch_add(1, Ordering::SeqCst);
        self.frames.lock().expect("pool")[dst_pfn as usize].copy_from_slice(plain_4k);
    }

    fn alloc_cipher_frame(&self) -> Option<u32> {
        let mut frames = self.frames.lock().expect("pool");
        let pfn = frames.len() as u32;
        frames.push([0u8; PAGE_SIZE]);
        Some(pfn)
    }

    fn free_cipher_frame(&self, _cipher_pfn: u32) {
        self.freed.fetch_add(1, Ordering::SeqCst);
    }
}

/// Drive one client-initiated exchange on a raw `Session` pair.
fn drive_session_exchange(
    client: &mut Session,
    server: &mut Session,
    ce: &mut dyn SessionExchange,
    se: &mut dyn SessionExchange,
    now: u64,
) {
    let started = client.rekey_step(ce, None, now).expect("the client starts");
    assert_eq!(started.len(), 1, "the client sends Tauth sealed");
    let mut packet = started.into_iter().next().unwrap();
    let msg = server
        .receive(&mut packet, now)
        .map(|verified| msg::decode_body(verified.header().typ, verified.body()).unwrap())
        .expect("the server opens the sealed Tauth");
    assert!(matches!(msg, Msg::Tauth { .. }));
    let rauth = server.rekey_step(se, Some(RekeyIncoming { tag: NOTAG, message: &msg }), now);
    let rauth = rauth.expect("the server answers Rauth");
    assert_eq!(rauth.len(), 1);
    let mut packet = rauth.into_iter().next().unwrap();
    let msg = client
        .receive(&mut packet, now)
        .map(|verified| msg::decode_body(verified.header().typ, verified.body()).unwrap())
        .expect("the client opens Rauth");
    assert!(matches!(msg, Msg::Rauth { .. }));

    let twrite = client
        .rekey_step(ce, Some(RekeyIncoming { tag: NOTAG, message: &msg }), now)
        .expect("the client sends Twrite");
    assert_eq!(twrite.len(), 1);
    let mut packet = twrite.into_iter().next().unwrap();
    let msg = server
        .receive(&mut packet, now)
        .map(|verified| msg::decode_body(verified.header().typ, verified.body()).unwrap())
        .expect("the server opens Twrite");
    assert!(matches!(msg, Msg::Twrite { .. }));

    let rwrite = server
        .rekey_step(se, Some(RekeyIncoming { tag: NOTAG, message: &msg }), now)
        .expect("the server answers Rwrite");
    let mut packet = rwrite.into_iter().next().unwrap();
    let msg = client
        .receive(&mut packet, now)
        .map(|verified| msg::decode_body(verified.header().typ, verified.body()).unwrap())
        .expect("the client opens Rwrite");
    assert!(matches!(msg, Msg::Rwrite { .. }));

    let tread = client
        .rekey_step(ce, Some(RekeyIncoming { tag: NOTAG, message: &msg }), now)
        .expect("the client sends Tread");
    let mut packet = tread.into_iter().next().unwrap();
    let msg = server
        .receive(&mut packet, now)
        .map(|verified| msg::decode_body(verified.header().typ, verified.body()).unwrap())
        .expect("the server opens Tread");
    assert!(matches!(msg, Msg::Tread { .. }));

    let rread = server
        .rekey_step(se, Some(RekeyIncoming { tag: NOTAG, message: &msg }), now)
        .expect("the server answers Rread");
    let mut packet = rread.into_iter().next().unwrap();
    let msg = client
        .receive(&mut packet, now)
        .map(|verified| msg::decode_body(verified.header().typ, verified.body()).unwrap())
        .expect("the client opens Rread");
    assert!(matches!(msg, Msg::Rread { .. }));

    let done = client
        .rekey_step(ce, Some(RekeyIncoming { tag: NOTAG, message: &msg }), now)
        .expect("the client derives generation 1");
    assert!(done.is_empty(), "deriving keys sends nothing by itself");
}

#[test]
fn mounted_tail_stays_lazy_and_keeps_adjacent_file_bytes() {
    use port::devmnt;
    static HOOKS: Once = Once::new();
    HOOKS.call_once(|| {
        port::devcons::set_user_hooks(port::devcons::UserHooks {
            current: || b"glenda".to_vec(),
            set: |_| {},
        });
    });

    let loopback = port::aead_loop::start("aeadloop=1").unwrap();
    let root = loopback.attach_root(b"").unwrap();
    let mut file = devmnt::walk(&root, b"data1").unwrap();
    let mnt = devmnt::mnt_of(&file).unwrap();
    assert_eq!(devmnt::write(&mut file, b"textDATA", 4096).unwrap(), 8);
    let (mount_id, generation, keys) = mnt.sealed_transport().unwrap().bulkpage_mount().unwrap();
    let pool = Arc::new(SharedFramePool::new());
    let backing = Arc::new(AeadBackingTable::<1>::new());
    let pager = Arc::new(SealedSegmentPager::new(
        mount_id, 0x1000, 0, backing.clone(), generation, keys, pool.clone(), true,
    ).for_image_page(4).unwrap());
    let staged = devmnt::read_sealed_pages(&file, 4096, 1, pager.clone()).unwrap();
    assert_eq!(staged.data_len(), 8);
    assert_eq!(backing.sealed_ticket(0).unwrap().valid_len, 4);
    let ordinary = devmnt::read_all_except_quiet(&file, 4104, &[(4096, 4100)]).unwrap();
    assert_eq!(&ordinary[4096..], b"\0\0\0\0DATA");
    assert_eq!(pool.decrypts(), 0);
    pager.resolve(0x1002, 0).unwrap();
    let frame = pool.frame(backing.resident_pfn(0).unwrap());
    assert_eq!(&frame[..4], b"text");
    assert!(frame[4..].iter().all(|&b| b == 0));
    let mut tail = [0; PAGE_SIZE];
    assert_eq!(devmnt::read(&mut file, &mut tail, 4096).unwrap(), 8);
    assert_eq!(&tail[..8], b"textDATA");
}

#[test]
fn compact_bulk_tails_fault_and_drain_only_the_authenticated_prefix() {
    let (mut server, mut client) = exportfs_sessions();
    for typ in [wire::RREAD, wire::RSTREAM] {
        for len in [0usize, 1, 4095, 4096, 4097] {
            let data: Vec<_> = (0..len).map(|i| (i % 251 + 1) as u8).collect();
            let (prefix, body) = if typ == wire::RREAD {
                (4, encoded(&Msg::Rread { data: data.clone() }))
            } else {
                (16, encoded(&Msg::Rstream { stream_id: 0xf123, chunk_seq: 5, data: data.clone() }))
            };
            let mut packet = server.session_mut().seal_lane(
                MeshLane::BulkPage, typ, 1, [0; 8], &Exts::default(), &body, 0,
            ).unwrap();
            assert_eq!(packet.len(), 28 + 16 + prefix + len + 32);
            let verified = client.open_lane(
                MeshLane::BulkPage, Unverified::new(&mut packet, 8192).unwrap(), 0, false,
            ).unwrap();
            let pool = FramePool::new(2);
            let backing = AeadBackingTable::<2>::new();
            let result = stage_verified_bulk(&client, MOUNT_ID, &verified, verified.body(),
                &[0, 1], 0, &pool, &backing);
            if len == 0 {
                assert!(result.is_err());
                assert_eq!(backing.sealed_count(MOUNT_ID, 0), 0);
                continue;
            }
            let staged = result.unwrap();
            assert_eq!(staged.data_len() as usize, len);
            assert_eq!(staged.pages, len.div_ceil(PAGE_SIZE));
            let materializer = PoolMaterializer {
                pool: &pool, keys: client.recv_keys_snapshot(), decrypted: Arc::new(AtomicUsize::new(0)),
            };
            for (i, chunk) in data.chunks(PAGE_SIZE).enumerate() {
                let ticket = backing.sealed_ticket(i).unwrap();
                assert_eq!(usize::from(ticket.valid_len), chunk.len());
                assert_eq!(ticket.pkt_page_idx as usize, i);
                let mut frame = pool.read(i as u32);
                let start = prefix + i * PAGE_SIZE;
                assert_eq!(&frame[..chunk.len()], &verified.body()[start..start + chunk.len()]);
                assert!(frame[chunk.len()..].iter().all(|&b| b == 0));
                frame[chunk.len()..].fill(0xa5);
                pool.write(i as u32, &frame);
            }
            if typ == wire::RSTREAM {
                assert_eq!(backing.materialize_retiring_generation(MOUNT_ID, 0, &materializer).unwrap(), staged.pages);
            }
            for (i, chunk) in data.chunks(PAGE_SIZE).enumerate().rev() {
                backing.resolve_page_fault_in_place(i, i * PAGE_SIZE, &materializer).unwrap();
                let frame = pool.read(i as u32);
                assert_eq!(&frame[..chunk.len()], chunk);
                assert!(frame[chunk.len()..].iter().all(|&b| b == 0));
            }
            assert_eq!(materializer.decrypted.load(Ordering::SeqCst), staged.pages);
        }
    }
}

#[test]
fn authenticated_bad_counts_cannot_publish_a_ticket() {
    let (mut server, mut client) = exportfs_sessions();
    let pool = FramePool::new(1);
    let backing = AeadBackingTable::<1>::new();
    for (typ, prefix) in [(wire::RREAD, 4), (wire::RSTREAM, 16)] {
        for count in [0u32, 1, 4097, u32::MAX] {
            let mut body = vec![0; prefix + PAGE_SIZE];
            body[prefix - 4..prefix].copy_from_slice(&count.to_le_bytes());
            let mut packet = server.session_mut().seal_lane(
                MeshLane::BulkPage, typ, 1, [0; 8], &Exts::default(), &body, 0,
            ).unwrap();
            let verified = client.open_lane(
                MeshLane::BulkPage, Unverified::new(&mut packet, 8192).unwrap(), 0, false,
            ).unwrap();
            assert!(stage_verified_bulk(&client, MOUNT_ID, &verified, verified.body(),
                &[0], 0, &pool, &backing).is_err());
            assert_eq!(backing.slot_pfn(0), None);
            assert_eq!(pool.read(0), [0; PAGE_SIZE]);
        }
    }
}

#[test]
fn image_page_cannot_expose_the_next_segment_or_hide_a_short_read() {
    let (mut server, mut client) = exportfs_sessions();
    let mut packet = server.session_mut().seal_lane(
        MeshLane::BulkPage, wire::RREAD, 1, [0; 8], &Exts::default(),
        &encoded(&Msg::Rread { data: b"textDATA".to_vec() }), 0,
    ).unwrap();
    let verified = client.open_lane(
        MeshLane::BulkPage, Unverified::new(&mut packet, 8192).unwrap(), 0, false,
    ).unwrap();
    let pool = Arc::new(SharedFramePool::new());
    let make = |len| SealedSegmentPager::<1, _>::new(
        MOUNT_ID, 0x1000, 0, Arc::new(AeadBackingTable::new()), 0,
        client.recv_keys_snapshot(), pool.clone(), true,
    ).for_image_page(len).unwrap();
    let short = make(9);
    assert!(short.stage_bulk(&client, &verified, verified.body(), 0).is_err());
    assert_eq!(short.backing().slot_pfn(0), None);
    let pager = make(4);
    pager.stage_bulk(&client, &verified, verified.body(), 0).unwrap();
    assert_eq!(pool.decrypts(), 0);
    let pfn = pager.backing().slot_pfn(0).unwrap();
    pager.resolve(0x1000, 0).unwrap();
    assert_eq!(&pool.frame(pfn)[..4], b"text");
    assert!(pool.frame(pfn)[4..].iter().all(|&b| b == 0));
    pager.note_mapped(0x1000);
    assert!(pager.stage_bulk(&client, &verified, verified.body(), 0).is_err());
    drop(pager);
    assert_eq!(pool.freed_count(), 0, "mapping owns the resident frame");
}

#[test]
fn aead_exportfs_bulkpage_rread_stages_sealed_and_fault_decrypts() {
    const VA: usize = 0x40_0000;
    const PID: u64 = 77;

    let (mut server, mut client) = exportfs_sessions();
    let mut vfs = SimpleVfs::new();
    let original: Vec<[u8; PAGE_SIZE]> = (0..2).map(page_fill).collect();
    let file = vfs.add_file(b"rhello", &original.concat());
    let root = vfs.root_qid();

    let attach = exportfs_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TATTACH,
        1,
        &Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() },
    );
    assert_eq!(attach, Msg::Rattach { qid: root });
    let walk = exportfs_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWALK,
        2,
        &Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"rhello".to_vec()] },
    );
    assert_eq!(walk, Msg::Rwalk { wqid: vec![file] });

    // The first page arrives as a page-aligned BulkPage frame; nothing on RX
    // decrypts it, and the ciphertext differs from the file's plaintext.
    let mut reply = exportfs_bulk_read(&mut client, &mut server, &mut vfs, 2, 3, 0);
    let verified = client
        .open_lane(
            MeshLane::BulkPage,
            Unverified::new(&mut reply, 8192).expect("the bulk reply frames"),
            0,
            false,
        )
        .expect("the exportfs Rread is sealed on MeshLane::BulkPage");
    assert_eq!(verified.body().len(), 4 + PAGE_SIZE, "count plus one sealed page");
    let ciphertext = verified.body().to_vec();
    assert_ne!(&ciphertext[4..], &original[0][..], "the page is ciphertext on RX");

    let pool = SharedFramePool::new();
    let backing = Arc::new(AeadBackingTable::<2>::new());
    let pager = Arc::new(SealedSegmentPager::<2, SharedFramePool>::new(
        MOUNT_ID,
        VA,
        0,
        Arc::clone(&backing),
        client.generation(),
        client.recv_keys_snapshot(),
        Arc::new(pool.clone()),
        true,
    ));
    let staged = pager
        .stage_bulk(&client, &verified, &ciphertext, 0)
        .expect("the verified ciphertext stages");
    assert_eq!(staged.pages, 1);
    assert_eq!(staged.data_len(), PAGE_SIZE as u32);
    assert_eq!(backing.sealed_count(MOUNT_ID, 0), 1, "one sealed frame");
    assert_eq!(pool.decrypts(), 0, "staging decrypts no page");
    let cipher_pfn = backing.sealed_ticket(0).expect("sealed").cipher_pfn;
    assert_ne!(pool.frame(cipher_pfn), original[0], "the staged frame stays ciphertext");

    // Only the first fault materializes the page.
    let first = pager.resolve(VA + 3, 99).expect("the first fault resolves");
    let plain_pfn = match first {
        FaultResolution::Materialized { plain_pfn }
        | FaultResolution::AlreadyResident { plain_pfn } => plain_pfn,
    };
    pager.note_mapped(VA + 3);
    assert_eq!(pool.frame(plain_pfn), original[0], "the fault decrypts the exact bytes");
    assert_eq!(pool.decrypts(), 1, "one decrypt for the first fault");
    let again = pager.resolve(VA + 0x40, 100).expect("a resident fault");
    assert!(matches!(again, FaultResolution::AlreadyResident { .. }));
    assert_eq!(pool.decrypts(), 1, "a resident page never re-decrypts");

    // The second page arrives sealed and is staged but never faulted.
    let mut reply = exportfs_bulk_read(&mut client, &mut server, &mut vfs, 2, 4, PAGE_SIZE as u64);
    let verified = client
        .open_lane(
            MeshLane::BulkPage,
            Unverified::new(&mut reply, 8192).expect("the bulk reply frames"),
            0,
            false,
        )
        .expect("the second exportfs Rread is sealed on BulkPage");
    let staged = pager
        .stage_bulk(&client, &verified, verified.body(), 1)
        .expect("the second page stages");
    assert_eq!(staged.pages, 1);
    assert_eq!(backing.sealed_count(MOUNT_ID, 0), 1);

    assert!(register_segment(BulkPageSegment {
        pid: PID,
        va_start: VA,
        va_end: VA + 2 * PAGE_SIZE,
        pager: pager.clone(),
        mount_id: MOUNT_ID,
    }));
    assert!(port::pager_bridge::pager_for(PID, VA + PAGE_SIZE).is_some());

    // Cross the client's eight-packet threshold, then run the exchange.  The
    // server's in-band marker retires generation 0 and the mount drain
    // materializes the unfaulted second page before the keys are scrubbed.
    for i in 0..6u16 {
        let msg = exportfs_rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TFLUSH,
            100 + i,
            &Msg::Tflush { oldtag: 0 },
        );
        assert!(matches!(msg, Msg::Rflush));
    }
    assert!(client.rekey_due(), "eight client packets make a re-key due");
    let mut ce = TestExchange::with_payload(vec![Key::from_bytes([0x22; 32])], b"next-client".to_vec());
    let mut se = TestExchange::with_payload(vec![Key::from_bytes([0x22; 32])], b"next-server".to_vec());
    drive_session_exchange(&mut client, &mut server.session_mut(), &mut ce, &mut se, 0);
    let marker = server
        .session_mut()
        .rekey_step(&mut se, None, 0)
        .expect("the server sends its marker");
    assert_eq!(marker.len(), 1);
    let mut packet = marker.into_iter().next().unwrap();
    let msg = client
        .receive(&mut packet, 0)
        .map(|verified| msg::decode_body(verified.header().typ, verified.body()).unwrap())
        .expect("the client opens the marker");
    assert!(matches!(msg, Msg::Rrekey { kind: msg::REKEY_MARKER, .. }));
    let _replies = on_peer_rekey_marker(
        &mut client,
        MOUNT_ID,
        &mut ce,
        RekeyIncoming { tag: NOTAG, message: &msg },
        0,
    )
    .expect("the marker cutover drains before the scrub");
    assert_eq!(pool.decrypts(), 2, "the drain materializes the unfaulted page");
    let drained_pfn = backing.resident_pfn(1).expect("the drained page is resident");
    assert_eq!(pool.frame(drained_pfn), original[1], "the drained page is exact");
    assert_eq!(backing.sealed_count(MOUNT_ID, 0), 0, "no gen-0 frame stays sealed");
    assert_eq!(
        client.superseded_keys(Direction::ServerToClient),
        Superseded::Zeroized,
        "generation 0's RX keys are scrubbed after the drain"
    );
    assert_eq!(client.generation(), 1);

    assert_eq!(unregister_process(PID), 1);
    assert!(port::pager_bridge::pager_for(PID, VA).is_none());

    // Dropping the last pager reference releases the one still-owned frame.
    drop(pager);
    assert_eq!(pool.freed_count(), 1, "no sealed frame leaks at process exit");
}
