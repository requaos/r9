//! P3 RAS callback and OBIN gate pins (locked specification §6, §10; plan P3).
//!
//! These tests pin the P3 wire bodies and sealed frame sizes, the proactive
//! server callback fanout over the ordered Control queue, client-side idle
//! delivery/dedup/ring accounting, RAS/lease acknowledgement separation and
//! the open-time binary telemetry paths.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crypto::key::Key;
use crypto::lane::MeshLane;
use port::callback::CallbackKind;
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts};
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::{NOTAG, VERSION_AEAD};
use port::dat::{OREAD, Qid};
use port::devmnt::{
    ClientBootstrapDriver, Dialect, FactotumRpcChan, Mnt, MntAuthError, MntIo, Negotiated,
    poll_sessions, register_idle_mnt,
};
use port::devproc::{self, ProcHooks, ProcInfo};
use port::devras;
use port::exportfs::{
    DialectDecision, ExportSession, ExportVfs, ServerBootstrapDriver, SessionControl, SimpleVfs,
};
use port::features::{FEAT_RAS_CALLBACKS, FeaturePolicy, ServerFeaturePolicy};
use port::lease::{LeaseBroker, LeaseControl, LeaseError, LeaseWait};
use port::mcslock::{Lock, LockNode};
use port::ras::{
    self, OpenFormat, RasAck, RasAckStatus, RasEvent, RasEventKind, RasEventRing, RasSeverity,
};
use port::namec;

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

const SECRET: [u8; 32] = [0x55; 32];
const SERVER_NODE: [u8; 16] = [0xA1; 16];
const CLIENT_NODE: [u8; 16] = [0xB2; 16];

struct MockFactotum {
    peer: Option<[u8; 16]>,
}

impl MockFactotum {
    fn new(peer: Option<[u8; 16]>) -> Self {
        MockFactotum { peer }
    }
}

impl FactotumRpcChan for MockFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(b"server exchange bytes".to_vec())
    }
    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(Key::from_bytes(SECRET))
    }
    fn peer_node(&mut self) -> Option<[u8; 16]> {
        self.peer
    }
}

fn body(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("the message encodes");
    out
}

fn plain_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn ext_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let flags = if body.is_empty() { 0 } else { wire::FrameFlags::HAS_PAYLOAD };
    let header = wire::Header {
        size: (28 + body.len()) as u32,
        typ,
        tag,
        flags,
        fid_handle: [0u8; 8],
        seq: 0,
        ext_mask: 0,
        ext_len: 0,
    };
    let mut hdr = [0u8; 28];
    header.encode(&mut hdr);
    let mut out = Vec::with_capacity(28 + body.len());
    out.extend_from_slice(&hdr);
    out.extend_from_slice(body);
    out
}

fn ras_event(seq: u64, severity: RasSeverity, source: [u8; 16]) -> RasEvent {
    RasEvent {
        event_kind: RasEventKind::LinkDegraded,
        severity,
        affected_id: 7,
        source_node_id: source,
        event_seq: seq,
        timestamp_ns: 123,
        eta_ns: u64::MAX,
        pid: u32::MAX,
        proc_gen: 0,
    }
}

fn feature_exchange(
    server: &mut ServerBootstrapDriver,
    factotum: &mut MockFactotum,
    offer: Option<u32>,
) -> (ExportSession, Session, Vec<u8>) {
    let mut client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let tversion = plain_frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion {
            msize: 8192,
            version: VERSION_AEAD.to_vec(),
            feature_mask: offer,
        }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) =
        server.on_plain_frame(&tversion, factotum).expect("the server answers Tversion");
    match decision {
        Some(DialectDecision::NativeAead { negotiated_msize }) => {
            assert_eq!(negotiated_msize, 8192)
        }
        other => panic!("expected NativeAead, got {other:?}"),
    }
    client.absorb(&rversion);

    let tauth = plain_frame(
        wire::TAUTH,
        1,
        &body(&Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
    );
    client.absorb(&tauth);
    let (rauth, _, _) = server.on_plain_frame(&tauth, factotum).expect("Rauth");
    client.absorb(&rauth);

    let twrite = plain_frame(
        wire::TWRITE,
        2,
        &body(&Msg::Twrite { fid: 7, offset: 0, data: b"client exchange bytes".to_vec() }),
    );
    client.absorb(&twrite);
    let (rwrite, _, _) = server.on_plain_frame(&twrite, factotum).expect("Rwrite");
    client.absorb(&rwrite);

    let tread = plain_frame(wire::TREAD, 3, &body(&Msg::Tread { fid: 7, offset: 0, count: 512 }));
    client.absorb(&tread);
    let (rread, session, _) = server.on_plain_frame(&tread, factotum).expect("Rread");
    client.absorb(&rread);
    let session = *session.expect("the final Tread finishes the session");
    let secret = factotum.session_secret().expect("the factotum secret");
    let client_session = client.finish(secret);
    (session, client_session, rversion)
}

fn ras_server() -> (ExportSession, Session, MockFactotum) {
    let mut server = ServerBootstrapDriver::with_feature_policy(
        7,
        TransportConfig::default(),
        ServerFeaturePolicy { supported: FEAT_RAS_CALLBACKS },
    );
    let mut factotum = MockFactotum::new(Some(CLIENT_NODE));
    let (session, client, _) =
        feature_exchange(&mut server, &mut factotum, Some(FEAT_RAS_CALLBACKS));
    assert_eq!(session.negotiated_features(), FEAT_RAS_CALLBACKS);
    (session, client, factotum)
}

fn send_ack(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut SimpleVfs,
    factotum: &mut MockFactotum,
    tag: u16,
    event_seq: u64,
    status: RasAckStatus,
) -> Vec<Vec<u8>> {
    let ack = Msg::RfaultAck { ack: RasAck { event_seq, status } };
    let mut packet = client
        .seal(wire::RFAULT_ACK, tag, [0u8; 8], &Exts::default(), &body(&ack), 0)
        .expect("client seals RfaultAck");
    assert_eq!(packet.len(), 85, "sealed RfaultAck frame is exactly 85 bytes");
    let header = wire::Header::decode(packet[..28].try_into().unwrap());
    assert_eq!(header.size, 85);
    assert_eq!(header.typ, wire::RFAULT_ACK);
    assert_eq!(header.fid_handle, [0u8; 8]);
    assert_eq!(header.ext_mask, 0, "no extension TLV is emitted on Rfault_ack");
    assert_eq!(header.ext_len, 0);
    server.handle_packet(&mut packet, vfs, 0, factotum).expect("server handles RfaultAck")
}

// ---------------------------------------------------------------------------
// Wire pins and proactive server fanout
// ---------------------------------------------------------------------------

#[test]
fn aead_control_proactive_fault_callback_delivers_ras() {
    let _serial = serial();
    let (server, mut client, mut factotum) = ras_server();
    let server = Arc::new(Lock::new("ras-proactive-server", server));
    let captured = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));

    struct CaptureIo(Arc<Mutex<Vec<Vec<u8>>>>);
    impl MntIo for CaptureIo {
        fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
            self.0.lock().unwrap().push(buf.to_vec());
            Ok(buf.len() as u64)
        }
        fn read_some(&mut self, _buf: &mut [u8]) -> port::Result<u64> {
            Ok(0)
        }
    }

    let control = Arc::new(SessionControl::new(
        Arc::clone(&server),
        Arc::new(Lock::new(
            "ras-proactive-io",
            Box::new(CaptureIo(Arc::clone(&captured))) as Box<dyn MntIo + Send>,
        )),
        || 0,
    ));

    let event = ras_event(1, RasSeverity::Warning, SERVER_NODE);
    // Body validation pin: reserved byte and pid==u32::MAX/proc_gen rules.
    let mut bad = event.encode();
    bad[3] = 1;
    assert!(RasEvent::decode(&bad).is_err(), "nonzero reserved byte is invalid");
    let mut bad = event.encode();
    bad[52] = 1;
    assert!(
        RasEvent::decode(&bad).is_err(),
        "non-process pid requires proc_gen == 0"
    );
    let mut bad = event.encode();
    bad[2] = 9;
    assert!(RasEvent::decode(&bad).is_err(), "unknown severity is invalid");
    let mut bad = event.encode();
    bad[0..2].copy_from_slice(&99u16.to_le_bytes());
    assert!(RasEvent::decode(&bad).is_err(), "unknown event kind is invalid");
    assert!(ras::publish_local_event(event), "the subscribed session accepted the event");
    let frames = captured.lock().unwrap().clone();
    assert_eq!(frames.len(), 1, "one RAS callback frame reached the writer");
    let frame = &frames[0];
    assert_eq!(frame.len(), 136, "sealed Tfault_event is 28+16+60+32 = 136 bytes");
    let header = wire::Header::decode(frame[..28].try_into().unwrap());
    assert_eq!(header.size, 136);
    assert_eq!(header.typ, wire::TFAULT_EVENT);
    assert!(port::chan::is_server_callback_tag(header.tag));
    assert_eq!(header.fid_handle, [0u8; 8], "RAS callbacks use an all-zero FidHandle");
    assert_eq!(header.ext_mask, 0, "no extension TLV is emitted");
    assert_eq!(header.ext_len, 0);
    assert_eq!(header.flags & wire::FrameFlags::HAS_PAYLOAD, wire::FrameFlags::HAS_PAYLOAD);

    let mut owned = frame.clone();
    let verified = client
        .open_lane(
            MeshLane::Control,
            Unverified::new(&mut owned, 8192).expect("frame frames"),
            0,
            true,
        )
        .expect("the client opens the sealed Control callback");
    assert_eq!(verified.header().typ, wire::TFAULT_EVENT);
    assert_eq!(verified.body().len(), 60);
    assert_eq!(msg::decode_body(wire::TFAULT_EVENT, verified.body()), Ok(Msg::TfaultEvent { event }));
    assert_ne!(
        &frame[44..104],
        event.encode().as_slice(),
        "the event body is encrypted, not cleartext"
    );

    // A legacy peer (FEAT_RAS_CALLBACKS clear) never emits a RAS callback.
    let mut legacy_server = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut legacy_factotum = MockFactotum::new(Some(CLIENT_NODE));
    let (mut legacy, _legacy_client, _) =
        feature_exchange(&mut legacy_server, &mut legacy_factotum, Some(FEAT_RAS_CALLBACKS));
    assert_eq!(legacy.negotiated_features(), 0);
    assert!(
        legacy
            .seal_callback_kind(
                CallbackKind::RasEvent,
                0x8000,
                &Msg::TfaultEvent { event },
                0,
            )
            .is_err(),
        "a session without FEAT_RAS_CALLBACKS cannot seal Tfault_event"
    );
    assert_eq!(legacy.pending_callbacks_len(), 0);

    // A real idle-runtime pump, not a manual service_callbacks() call,
    // delivers the event to the subscribed client and writes its ACK.
    let local = Arc::new(Mutex::new(LocalState::default()));
    let mnt = local_ext_mnt(Arc::clone(&local), FEAT_RAS_CALLBACKS, 7);
    mnt.set_ras_peer_node(Some(SERVER_NODE));
    assert!(register_idle_mnt(&mnt));
    local
        .lock()
        .unwrap()
        .outq
        .extend(ext_frame(wire::TFAULT_EVENT, 0x8000, &event.encode()));
    let serviced = poll_sessions(0);
    assert!(serviced >= 1, "poll_sessions drove the idle callback pump");
    assert_eq!(mnt.ras_events_snapshot(), vec![event], "the event entered the client RAS ring");
    assert_eq!(mnt.ras_overflow_count(), 0);
    let acks = local.lock().unwrap().acks.clone();
    assert_eq!(
        acks,
        vec![(0x8000, RasAck { event_seq: 1, status: RasAckStatus::Accepted })],
        "the idle pump acknowledged the RAS event on Control"
    );
    drop(control);
    drop(server);
    drop(mnt);
    let _ = (&mut factotum, &mut client);
}

// ---------------------------------------------------------------------------
// ACK correlation: RAS never touches the lease broker
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FakeLease {
    calls: AtomicUsize,
}

impl LeaseBroker for FakeLease {
    fn acquire_read(&self, _qid: u64, _client_id: u32, _now_ms: u64) -> Result<u64, LeaseError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(1)
    }
    fn request_write(
        &self,
        _qid: u64,
        _writer: u32,
        _now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(None)
    }
    fn wait(&self, _wait: &LeaseWait, _now: &dyn Fn() -> u64) -> Result<u64, LeaseError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(1)
    }
    fn on_revoke_ack(&self, _qid: u64, _client_id: u32) -> Result<bool, LeaseError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(true)
    }
    fn release(&self, _qid: u64, _client_id: u32) -> Result<(), LeaseError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    fn is_client_fenced(&self, _client_id: u32) -> bool {
        self.calls.fetch_add(1, Ordering::Relaxed);
        false
    }
    fn register(&self, _client_id: u32, _control: Arc<dyn LeaseControl>) {
        self.calls.fetch_add(1, Ordering::Relaxed);
    }
    fn deregister(&self, _client_id: u32) {
        self.calls.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn aead_control_ras_ack_correlation_never_mutates_lease() {
    let _serial = serial();
    let (mut server, mut client, mut factotum) = ras_server();
    let lease = Arc::new(FakeLease::default());
    server.set_lease(lease.clone(), 7, || 0);

    let lease_msg = Msg::TleaseRevoke {
        qid_path: 55,
        lease_gen: 3,
        target_mode: 2,
        num_blocks: 1,
        block_ranges: vec![0, 0, 0, 0, 1, 0, 0, 0],
    };
    let lease_tag = 0x8000u16;
    let lease_packet = server
        .seal_callback_kind(CallbackKind::LeaseRevoke, lease_tag, &lease_msg, 0)
        .expect("lease revoke seals");
    assert!(lease_packet.len() > 0);
    let event = ras_event(1, RasSeverity::Critical, SERVER_NODE);
    let ras_tag = 0x8001u16;
    let ras_packet = server
        .seal_callback_kind(CallbackKind::RasEvent, ras_tag, &Msg::TfaultEvent { event }, 0)
        .expect("RAS event seals");
    assert_eq!(ras_packet.len(), 136);
    assert_eq!(server.pending_callbacks_len(), 2);
    assert_eq!(server.pending_callback_kind(lease_tag), Some(CallbackKind::LeaseRevoke));
    assert_eq!(server.pending_callback_kind(ras_tag), Some(CallbackKind::RasEvent));

    let mut vfs = SimpleVfs::new();
    let replies = send_ack(
        &mut client,
        &mut server,
        &mut vfs,
        &mut factotum,
        ras_tag,
        1,
        RasAckStatus::Accepted,
    );
    assert!(replies.is_empty(), "callbacks have no RPC reply");
    assert_eq!(server.pending_callbacks_len(), 1);
    assert_eq!(server.pending_callback_kind(lease_tag), Some(CallbackKind::LeaseRevoke));
    assert_eq!(
        lease.calls.load(Ordering::Relaxed),
        0,
        "handling an Rfault_ack must never touch the lease broker"
    );

    // A RAS acknowledgement carrying the lease callback tag is a kind
    // mismatch, leaves the lease pending, and still touches no lease state.
    let replies = send_ack(
        &mut client,
        &mut server,
        &mut vfs,
        &mut factotum,
        lease_tag,
        1,
        RasAckStatus::Accepted,
    );
    assert!(replies.is_empty());
    assert_eq!(server.pending_callbacks_len(), 1);
    assert_eq!(server.pending_callback_kind(lease_tag), Some(CallbackKind::LeaseRevoke));
    assert_eq!(lease.calls.load(Ordering::Relaxed), 0, "kind mismatch stays out of the lease table");

    // Replaying the retired RAS tag is ignored and remains lease-free.
    let replies = send_ack(
        &mut client,
        &mut server,
        &mut vfs,
        &mut factotum,
        ras_tag,
        1,
        RasAckStatus::Accepted,
    );
    assert!(replies.is_empty());
    assert_eq!(lease.calls.load(Ordering::Relaxed), 0, "duplicate ack never mutates lease state");
}

// ---------------------------------------------------------------------------
// Duplicate event dedup and ACK without re-enqueue
// ---------------------------------------------------------------------------

#[test]
fn aead_control_ras_duplicate_ack_without_reenqueue() {
    let _serial = serial();
    let local = Arc::new(Mutex::new(LocalState::default()));
    let mnt = local_ext_mnt(Arc::clone(&local), FEAT_RAS_CALLBACKS, 9);
    mnt.set_ras_peer_node(Some(SERVER_NODE));
    assert!(register_idle_mnt(&mnt));

    let event = ras_event(11, RasSeverity::Info, SERVER_NODE);
    let body = event.encode();
    {
        let mut state = local.lock().unwrap();
        state.outq.extend(ext_frame(wire::TFAULT_EVENT, 0x8000, &body));
        state.outq.extend(ext_frame(wire::TFAULT_EVENT, 0x8001, &body));
    }
    let serviced = poll_sessions(0);
    assert!(serviced >= 2, "the idle pump handled both callback frames");
    assert_eq!(mnt.ras_events_snapshot(), vec![event], "the duplicate did not re-enqueue");
    assert_eq!(mnt.ras_overflow_count(), 0, "duplicates consume no ring capacity");
    let acks = local.lock().unwrap().acks.clone();
    assert_eq!(
        acks,
        vec![
            (0x8000, RasAck { event_seq: 11, status: RasAckStatus::Accepted }),
            (0x8001, RasAck { event_seq: 11, status: RasAckStatus::Accepted }),
        ],
        "a duplicate is acknowledged accepted without re-enqueue"
    );

    // Wrong authenticated source is rejected with status 1 and not enqueued.
    let forged = ras_event(12, RasSeverity::Warning, CLIENT_NODE);
    {
        let mut state = local.lock().unwrap();
        state.outq.extend(ext_frame(wire::TFAULT_EVENT, 0x8002, &forged.encode()));
    }
    let _ = poll_sessions(0);
    assert_eq!(mnt.ras_events_snapshot(), vec![event], "source mismatch is not enqueued");
    assert_eq!(
        local.lock().unwrap().acks.last().copied(),
        Some((0x8002, RasAck { event_seq: 12, status: RasAckStatus::Invalid }))
    );
    drop(mnt);
}

// ---------------------------------------------------------------------------
// Bounded ring overflow policy and persistent accounting
// ---------------------------------------------------------------------------

#[test]
fn aead_control_ras_ring_overflow_accounting() {
    let _serial = serial();
    let mut ring = RasEventRing::new(2);
    let info = |seq| ras_event(seq, RasSeverity::Info, SERVER_NODE);
    let critical = |seq| ras_event(seq, RasSeverity::Critical, SERVER_NODE);
    ring.push(info(1));
    ring.push(info(2));
    ring.push(info(3));
    assert_eq!(ring.overflow_count(), 1);
    assert_eq!(ring.snapshot().iter().map(|e| e.event_seq).collect::<Vec<_>>(), vec![2, 3]);
    ring.push(critical(4));
    assert_eq!(ring.overflow_count(), 2, "incoming critical evicts the oldest info");
    assert_eq!(ring.snapshot().iter().map(|e| e.event_seq).collect::<Vec<_>>(), vec![3, 4]);
    ring.push(critical(5));
    assert_eq!(ring.overflow_count(), 3, "the oldest info/warning is still preferred");
    assert_eq!(ring.snapshot().iter().map(|e| e.event_seq).collect::<Vec<_>>(), vec![4, 5]);
    ring.push(critical(6));
    assert_eq!(ring.overflow_count(), 4, "all-critical ring evicts its oldest event");
    assert_eq!(ring.snapshot().iter().map(|e| e.event_seq).collect::<Vec<_>>(), vec![5, 6]);
    ring.push(info(7));
    assert_eq!(ring.overflow_count(), 5, "incoming info is dropped when no info/warning is queued");
    assert_eq!(ring.snapshot().iter().map(|e| e.event_seq).collect::<Vec<_>>(), vec![5, 6]);

    // Session ring integration: overflow persists and is visible to devras.
    let local = Arc::new(Mutex::new(LocalState::default()));
    let mnt = local_ext_mnt(Arc::clone(&local), FEAT_RAS_CALLBACKS, 1);
    mnt.set_ras_peer_node(Some(SERVER_NODE));
    mnt.set_ras_ring_capacity(1);
    assert!(register_idle_mnt(&mnt));
    let warning = ras_event(1, RasSeverity::Warning, SERVER_NODE);
    let crit = ras_event(2, RasSeverity::Critical, SERVER_NODE);
    let dropped = ras_event(3, RasSeverity::Info, SERVER_NODE);
    {
        let mut state = local.lock().unwrap();
        state.outq.extend(ext_frame(wire::TFAULT_EVENT, 0x8010, &warning.encode()));
        state.outq.extend(ext_frame(wire::TFAULT_EVENT, 0x8011, &crit.encode()));
        state.outq.extend(ext_frame(wire::TFAULT_EVENT, 0x8012, &dropped.encode()));
    }
    let _ = poll_sessions(0);
    assert_eq!(mnt.ras_events_snapshot(), vec![crit]);
    assert_eq!(mnt.ras_overflow_count(), 2);
    let _ = mnt.ras_events_snapshot();
    assert_eq!(mnt.ras_overflow_count(), 2, "overflow counter persists across reads");
    port::devras::install_ring(mnt.ras_ring());
    let root = devras::attach();
    let overflow = devras::walk(&root, b"overflow").unwrap();
    let mut ov = namec::open_chan(&overflow, OREAD | ras::O_BINARY).expect("open binary overflow");
    let mut bytes = [0u8; 8];
    let n = namec::pread(&mut ov, &mut bytes, 0).expect("binary overflow read");
    assert_eq!(n, 8);
    assert_eq!(u64::from_le_bytes(bytes), 2);
    let n = namec::pread(&mut ov, &mut bytes, 0).expect("second binary overflow read");
    assert_eq!(n, 8);
    assert_eq!(u64::from_le_bytes(bytes), 2, "overflow count persists across reads");
    drop(mnt);
}

// ---------------------------------------------------------------------------
// Concurrent RAS and lease producers preserve Control order
// ---------------------------------------------------------------------------

#[test]
fn aead_control_concurrent_producers_preserve_sequence_write_order() {
    let _serial = serial();
    let (server, mut client, _factotum) = ras_server();
    let server = Arc::new(Lock::new("ras-concurrent-server", server));
    let captured = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));

    struct CaptureIo(Arc<Mutex<Vec<Vec<u8>>>>);
    impl MntIo for CaptureIo {
        fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
            self.0.lock().unwrap().push(buf.to_vec());
            Ok(buf.len() as u64)
        }
        fn read_some(&mut self, _buf: &mut [u8]) -> port::Result<u64> {
            Ok(0)
        }
    }
    let control = Arc::new(SessionControl::new(
        Arc::clone(&server),
        Arc::new(Lock::new(
            "ras-concurrent-io",
            Box::new(CaptureIo(Arc::clone(&captured))) as Box<dyn MntIo + Send>,
        )),
        || 0,
    ));

    const LEASE_EACH: usize = 16;
    const RAS_EACH: usize = 16;
    let mut threads = Vec::new();
    {
        let control = Arc::clone(&control);
        threads.push(std::thread::spawn(move || {
            for i in 0..LEASE_EACH {
                let revoke = Msg::TleaseRevoke {
                    qid_path: 70 + i as u64,
                    lease_gen: 1,
                    target_mode: 2,
                    num_blocks: 1,
                    block_ranges: vec![0, 0, 0, 0, 1, 0, 0, 0],
                };
                control
                    .send_callback(CallbackKind::LeaseRevoke, 0x8000 + i as u16, &revoke)
                    .expect("lease callback send");
            }
        }));
    }
    for producer in 0..2u8 {
        threads.push(std::thread::spawn(move || {
            let source = [0x30 + producer; 16];
            for i in 0..RAS_EACH {
                let event = ras_event(i as u64 + 1, RasSeverity::Warning, source);
                assert!(ras::publish_local_event(event), "proactive RAS publish accepted");
            }
        }));
    }
    for thread in threads {
        thread.join().expect("producer thread");
    }

    let frames = captured.lock().unwrap().clone();
    assert_eq!(frames.len(), LEASE_EACH + 2 * RAS_EACH);
    let mut tags = Vec::new();
    let mut ras_by_source: std::collections::BTreeMap<[u8; 16], Vec<u64>> =
        std::collections::BTreeMap::new();
    for (index, frame) in frames.iter().enumerate() {
        let header = wire::Header::decode(frame[..28].try_into().unwrap());
        assert_eq!(
            header.seq, index as u64,
            "Control seal sequence and writer order cannot invert under concurrent producers"
        );
        assert!(port::chan::is_server_callback_tag(header.tag));
        assert_eq!(header.fid_handle, [0u8; 8]);
        let mut owned = frame.clone();
        let verified = client
            .open_lane(
                MeshLane::Control,
                Unverified::new(&mut owned, 8192).expect("captured Control frame frames"),
                0,
                true,
            )
            .expect("captured frames open in exact wire order");
        assert_eq!(verified.header().tag, header.tag);
        let message =
            msg::decode_body(verified.header().typ, verified.body()).expect("callback body");
        match message {
            Msg::TfaultEvent { event } => {
                ras_by_source.entry(event.source_node_id).or_default().push(event.event_seq);
            }
            Msg::TleaseRevoke { qid_path, .. } => {
                assert!((70..70 + LEASE_EACH as u64).contains(&qid_path));
            }
            other => panic!("unexpected callback {other:?}"),
        }
        tags.push(header.tag);
    }
    tags.sort_unstable();
    tags.dedup();
    assert_eq!(tags.len(), frames.len(), "every callback tag is unique");
    for (source, seqs) in ras_by_source {
        assert_eq!(seqs.len(), RAS_EACH, "each RAS producer delivered all events ({source:?})");
        let mut sorted = seqs.clone();
        sorted.sort_unstable();
        assert_eq!(seqs, sorted, "each producer's event sequence stays ordered");
    }
    drop(control);
    let node = LockNode::new();
    let pending = server.lock(&node).pending_callbacks_len();
    assert_eq!(pending, LEASE_EACH + 2 * RAS_EACH);
}

// ---------------------------------------------------------------------------
// OBIN open-time negotiation and binary telemetry codecs
// ---------------------------------------------------------------------------

fn hook_list() -> Vec<u64> {
    vec![42]
}
fn hook_info(pid: u64, lend: &mut dyn FnMut(ProcInfo<'_>)) -> bool {
    if pid != 42 {
        return false;
    }
    lend(ProcInfo {
        name: b"worker",
        user: b"glenda",
        state: "Running",
        args: b"worker\0-a",
        pri: 9,
    });
    true
}
fn hook_ok_pri(_pid: u64, _pri: u32) -> port::Result<()> {
    Ok(())
}
fn hook_ok_unit(_pid: u64) -> port::Result<()> {
    Ok(())
}
fn hook_ns(_pid: u64, _lend: &mut dyn FnMut(&port::pgrp::Pgrp, &[u8])) -> bool {
    false
}

#[test]
fn aead_obinary_ras_and_proc_reject_unaligned_or_truncated_reads() {
    let _serial = serial();
    let ring = Arc::new(Lock::new("ras-test-ring", RasEventRing::new(2)));
    {
        let node = LockNode::new();
        let mut r = ring.lock(&node);
        r.push(ras_event(1, RasSeverity::Warning, SERVER_NODE));
        r.push(ras_event(2, RasSeverity::Warning, SERVER_NODE));
        r.push(ras_event(3, RasSeverity::Critical, SERVER_NODE));
        assert_eq!(r.overflow_count(), 1);
    }
    port::devras::install_ring(Arc::clone(&ring));
    let root = devras::attach();
    let events_walk = devras::walk(&root, b"events").unwrap();
    let overflow_walk = devras::walk(&root, b"overflow").unwrap();

    // ASCII is the default renderer.
    let mut ascii_events = namec::open_chan(&events_walk, OREAD).expect("open ASCII events");
    let mut text = vec![0u8; 4096];
    let n = namec::pread(&mut ascii_events, &mut text, 0).expect("ASCII events read");
    let text = std::str::from_utf8(&text[..n as usize]).expect("ASCII events utf8");
    assert!(text.contains("seq=2") && text.contains("seq=3"), "ASCII events render: {text}");
    assert!(!text.contains("seq=1"), "the evicted oldest info is absent");
    let mut ascii_overflow = namec::open_chan(&overflow_walk, OREAD).expect("open ASCII overflow");
    let mut small = [0u8; 64];
    let n = namec::pread(&mut ascii_overflow, &mut small, 0).expect("ASCII overflow read");
    assert_eq!(&small[..n as usize], b"1\n");

    // Binary events: fixed 60-byte little-endian records, whole-record reads only.
    let mut bin_events =
        namec::open_chan(&events_walk, OREAD | ras::O_BINARY).expect("open binary events");
    assert_eq!(OpenFormat::from_open_mode(bin_events.mode), OpenFormat::BINARY_V1);
    let mut records = [0u8; 120];
    let n = namec::pread(&mut bin_events, &mut records, 0).expect("binary events read two records");
    assert_eq!(n, 120);
    assert_eq!(&records[..60], ras_event(2, RasSeverity::Warning, SERVER_NODE).encode().as_slice());
    assert_eq!(&records[60..120], ras_event(3, RasSeverity::Critical, SERVER_NODE).encode().as_slice());
    assert!(
        namec::pread(&mut bin_events, &mut records[..60], 1).is_err(),
        "unaligned binary event offset is rejected"
    );
    assert!(
        namec::pread(&mut bin_events, &mut records[..30], 0).is_err(),
        "truncated/partial binary event record is rejected"
    );
    assert!(
        namec::pread(&mut bin_events, &mut records[..90], 0).is_err(),
        "a non-multiple-of-60 read is a partial record and is rejected"
    );
    let n = namec::pread(&mut bin_events, &mut records[..60], 120).expect("binary events EOF");
    assert_eq!(n, 0);

    // Binary overflow: one 8-byte LE record; unaligned/truncated reads fail;
    // repeated reads return the same persistent count.
    let mut bin_overflow =
        namec::open_chan(&overflow_walk, OREAD | ras::O_BINARY).expect("open binary overflow");
    let mut ov = [0u8; 8];
    assert_eq!(namec::pread(&mut bin_overflow, &mut ov, 0).expect("overflow read"), 8);
    assert_eq!(u64::from_le_bytes(ov), 1);
    assert_eq!(namec::pread(&mut bin_overflow, &mut ov, 0).expect("overflow reread"), 8);
    assert_eq!(u64::from_le_bytes(ov), 1, "overflow persists across reads");
    assert!(
        namec::pread(&mut bin_overflow, &mut ov, 1).is_err(),
        "unaligned binary overflow offset is rejected"
    );
    let mut short = [0u8; 7];
    assert!(
        namec::pread(&mut bin_overflow, &mut short, 0).is_err(),
        "truncated binary overflow read is rejected"
    );
    assert_eq!(namec::pread(&mut bin_overflow, &mut ov, 8).expect("overflow EOF"), 0);

    // /proc/<pid>/status: default ASCII unchanged, binary versioned record.
    devproc::set_proc_hooks(ProcHooks {
        list: hook_list,
        info: hook_info,
        set_pri: hook_ok_pri,
        set_private: hook_ok_unit,
        waitstop: hook_ok_unit,
        kill: hook_ok_unit,
        ns: hook_ns,
    });
    let proc_root = devproc::attach();
    let pid_dir = devproc::walk(&proc_root, b"42").unwrap();
    let status_walk = devproc::walk(&pid_dir, b"status").unwrap();
    let mut ascii_status = namec::open_chan(&status_walk, OREAD).expect("open ASCII status");
    let mut buf = [0u8; 512];
    let n = namec::pread(&mut ascii_status, &mut buf, 0).expect("ASCII status read");
    let status_text = std::str::from_utf8(&buf[..n as usize]).unwrap();
    let fields: Vec<&str> = status_text.split_whitespace().collect();
    assert!(fields.len() >= 12, "ASCII status keeps the ps field count: {status_text}");
    assert_eq!(&fields[..3], &["worker", "glenda", "Running"]);

    let mut bin_status =
        namec::open_chan(&status_walk, OREAD | ras::O_BINARY).expect("open binary status");
    let mut bin = [0u8; 512];
    let n = namec::pread(&mut bin_status, &mut bin, 0).expect("binary status read");
    assert_eq!(n as usize, devproc::PROC_STATUS_BINARY_LEN);
    assert_eq!(&bin[..8], b"R9PSTAT1");
    assert_eq!(u16::from_le_bytes([bin[8], bin[9]]), devproc::PROC_STATUS_BINARY_VERSION);
    let decoded = devproc::decode_status_binary(&bin[..n as usize]).expect("binary status decodes");
    assert_eq!(decoded.pid, 42);
    assert_eq!(decoded.name, b"worker");
    assert_eq!(decoded.user, b"glenda");
    assert_eq!(decoded.state, b"Running");
    assert_eq!(decoded.pri, 9);
    assert!(
        namec::pread(&mut bin_status, &mut bin, 1).is_err(),
        "unaligned binary status offset is rejected"
    );
    assert!(
        namec::pread(&mut bin_status, &mut bin[..128], 0).is_err(),
        "truncated binary status read is rejected"
    );
    assert_eq!(
        namec::pread(&mut bin_status, &mut bin, devproc::PROC_STATUS_BINARY_LEN as u64)
            .expect("binary status EOF"),
        0
    );
}

// ---------------------------------------------------------------------------
// Shared local-extended test transport (real idle pump path)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct LocalState {
    outq: VecDeque<u8>,
    extended: bool,
    acks: Vec<(u16, RasAck)>,
    requests: Vec<(u8, u16, u16)>,
    open_formats: Vec<(u32, u8, bool)>,
}

struct LocalIo(Arc<Mutex<LocalState>>);

impl LocalIo {
    fn push_reply(state: &mut LocalState, typ: u8, tag: u16, body: &[u8]) {
        let frame = ext_frame(typ, tag, body);
        state.outq.extend(frame);
    }
}

impl MntIo for LocalIo {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        let mut state = self.0.lock().unwrap();
        if !state.extended {
            let typ = buf[4];
            let tag = u16::from_le_bytes([buf[5], buf[6]]);
            assert_eq!(typ, wire::TVERSION, "classic negotiation starts with Tversion");
            let Msg::Tversion { msize, version, .. } =
                msg::decode_body(typ, &buf[7..]).expect("Tversion decodes")
            else {
                panic!("expected Tversion");
            };
            assert_eq!(version, port::devmnt::VERSION_AEAD_LOCAL);
            state.extended = true;
            let mut reply_body = Vec::new();
            msg::encode_body(
                &Msg::Rversion {
                    msize: msize.min(8192),
                    version: port::devmnt::VERSION_AEAD_LOCAL.to_vec(),
                    epoch: Some(7),
                    feature_mask: Some(FEAT_RAS_CALLBACKS),
                },
                &mut reply_body,
            )
            .unwrap();
            let reply = plain_frame(wire::RVERSION, tag, &reply_body);
            state.outq.extend(reply);
            return Ok(buf.len() as u64);
        }
        let header = wire::Header::decode(buf[..28].try_into().expect("extended header"));
        let ext_len = header.ext_len as usize;
        let req_body = &buf[28 + ext_len..header.size as usize];
        state.requests.push((header.typ, header.tag, header.ext_mask));
        match header.typ {
            wire::RFAULT_ACK => {
                let Msg::RfaultAck { ack } =
                    msg::decode_body(header.typ, req_body).expect("RfaultAck decodes")
                else {
                    panic!("expected RfaultAck");
                };
                state.acks.push((header.tag, ack));
            }
            wire::TOPEN => {
                let Msg::Topen { fid, mode } =
                    msg::decode_body(header.typ, req_body).expect("Topen decodes")
                else {
                    panic!("expected Topen");
                };
                let exts = tlv::parse(header.ext_mask, &buf[28..28 + ext_len]).unwrap_or_default();
                state.open_formats.push((fid, mode, exts.obinary));
                let reply = Msg::Ropen { qid: Qid { path: 2, vers: 0, typ: 0 }, iounit: 0 };
                Self::push_reply(&mut state, wire::ROPEN, header.tag, &body(&reply));
            }
            wire::TREAD => {
                let Msg::Tread { fid, .. } =
                    msg::decode_body(header.typ, req_body).expect("Tread decodes")
                else {
                    panic!("expected Tread");
                };
                let binary = state
                    .open_formats
                    .iter()
                    .rev()
                    .find(|(f, _, _)| *f == fid)
                    .is_some_and(|(_, _, binary)| *binary);
                let data = if binary { b"BIN".to_vec() } else { b"ASCII".to_vec() };
                let reply = Msg::Rread { data };
                Self::push_reply(&mut state, wire::RREAD, header.tag, &body(&reply));
            }
            _ => {}
        }
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, buf: &mut [u8]) -> port::Result<u64> {
        self.read_deadline(buf, 0)
    }

    fn read_deadline(&mut self, buf: &mut [u8], _timeout_ms: u64) -> port::Result<u64> {
        let mut state = self.0.lock().unwrap();
        let n = state.outq.len().min(buf.len());
        for slot in buf.iter_mut().take(n) {
            *slot = state.outq.pop_front().unwrap();
        }
        Ok(n as u64)
    }

    fn poll_idle(&mut self) -> port::Result<bool> {
        Ok(!self.0.lock().unwrap().outq.is_empty())
    }
}

fn local_ext_mnt(
    state: Arc<Mutex<LocalState>>,
    feature: u32,
    _epoch: u16,
) -> Arc<Mnt> {
    let r = Box::new(LocalIo(Arc::clone(&state)));
    let w = Box::new(LocalIo(Arc::clone(&state)));
    let policy = FeaturePolicy { offer: feature, required: feature };
    let Negotiated::Extended(mnt) =
        Mnt::negotiate_dialect_with_policy(r, w, 8192, Dialect::LocalExt, policy)
            .expect("local ext negotiation")
    else {
        panic!("expected an extended mount");
    };
    Arc::new(mnt)
}

#[test]
fn aead_obinary_open_time_negotiation_propagates_through_devmnt_and_exportfs() {
    let _serial = serial();
    // devmnt path: Topen carries EXT_OBINARY and the client stores per-open format.
    let state = Arc::new(Mutex::new(LocalState::default()));
    let mnt = local_ext_mnt(Arc::clone(&state), FEAT_RAS_CALLBACKS, 7);
    let (qid, _) = mnt
        .open_with_format(1, OREAD as u8, OpenFormat::BINARY_V1)
        .expect("binary open");
    assert_eq!(qid.path, 2);
    assert_eq!(mnt.open_format(1), OpenFormat::BINARY_V1);
    {
        let state = state.lock().unwrap();
        let (typ, _tag, mask) = *state
            .requests
            .iter()
            .find(|(typ, _, _)| *typ == wire::TOPEN)
            .expect("Topen reached the server");
        assert_eq!(typ, wire::TOPEN);
        assert_eq!(mask & port::chan::EXT_OBINARY, port::chan::EXT_OBINARY);
        assert_eq!(state.open_formats, vec![(1, OREAD as u8, true)]);
    }
    assert_eq!(mnt.read(1, 0, 3).expect("binary read"), b"BIN");
    let (qid, _) = mnt.open(2, OREAD as u8).expect("ASCII open");
    assert_eq!(qid.path, 2);
    assert_eq!(mnt.open_format(2), OpenFormat::Ascii);
    assert_eq!(mnt.read(2, 0, 5).expect("ASCII read"), b"ASCII");

    // exportfs path: Topen TLV selects per-fid format and Tread uses it.
    struct FormatVfs {
        opens: Vec<OpenFormat>,
        reads: Vec<OpenFormat>,
    }
    impl ExportVfs for FormatVfs {
        fn root_qid(&self) -> Qid {
            Qid { path: 1, vers: 0, typ: 0x80 }
        }
        fn walk(&mut self, _from: &Qid, name: &[u8]) -> Result<Qid, &'static str> {
            if name == b"status" {
                Ok(Qid { path: 2, vers: 0, typ: 0 })
            } else {
                Err("no such file")
            }
        }
        fn read(
            &mut self,
            _qid: &Qid,
            _offset: u64,
            _count: u32,
        ) -> Result<Vec<u8>, &'static str> {
            Ok(b"ASCII".to_vec())
        }
        fn open(
            &mut self,
            _qid: &Qid,
            _mode: u8,
            format: OpenFormat,
        ) -> Result<(), &'static str> {
            self.opens.push(format);
            Ok(())
        }
        fn read_with_format(
            &mut self,
            _qid: &Qid,
            _offset: u64,
            _count: u32,
            format: OpenFormat,
        ) -> Result<Vec<u8>, &'static str> {
            self.reads.push(format);
            Ok(if format.is_binary() { b"BIN".to_vec() } else { b"ASCII".to_vec() })
        }
        fn write(
            &mut self,
            _qid: &Qid,
            _offset: u64,
            _data: &[u8],
        ) -> Result<u32, &'static str> {
            Err("read-only")
        }
    }

    let mut server = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum = MockFactotum::new(Some(CLIENT_NODE));
    let (mut export, mut client_session, _) =
        feature_exchange(&mut server, &mut factotum, None);
    let mut vfs = FormatVfs { opens: Vec::new(), reads: Vec::new() };
    let rpc = |client: &mut Session,
               export: &mut ExportSession,
               vfs: &mut FormatVfs,
               factotum: &mut MockFactotum,
               typ: u8,
               tag: u16,
               exts: &Exts,
               message: &Msg|
     -> Msg {
        let mut packet = client
            .seal(typ, tag, [0u8; 8], exts, &body(message), 0)
            .expect("client seals");
        let replies =
            export.handle_packet(&mut packet, vfs, 0, factotum).expect("server handles");
        let mut reply = replies.into_iter().next().expect("server replies");
        let verified = client
            .open(Unverified::new(&mut reply, 8192).expect("reply frames"), 0)
            .expect("client opens reply");
        msg::decode_body(verified.header().typ, verified.body()).expect("reply decodes")
    };
    let attach = Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() };
    assert!(matches!(
        rpc(&mut client_session, &mut export, &mut vfs, &mut factotum, wire::TATTACH, 1, &Exts::default(), &attach),
        Msg::Rattach { .. }
    ));
    let walk = Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"status".to_vec()] };
    assert!(matches!(
        rpc(&mut client_session, &mut export, &mut vfs, &mut factotum, wire::TWALK, 2, &Exts::default(), &walk),
        Msg::Rwalk { .. }
    ));
    let open = Msg::Topen { fid: 2, mode: OREAD as u8 };
    assert!(matches!(
        rpc(
            &mut client_session,
            &mut export,
            &mut vfs,
            &mut factotum,
            wire::TOPEN,
            3,
            &Exts { obinary: true, ..Exts::default() },
            &open
        ),
        Msg::Ropen { .. }
    ));
    let read = Msg::Tread { fid: 2, offset: 0, count: 3 };
    assert_eq!(
        rpc(&mut client_session, &mut export, &mut vfs, &mut factotum, wire::TREAD, 4, &Exts::default(), &read),
        Msg::Rread { data: b"BIN".to_vec() }
    );
    let walk = Msg::Twalk { fid: 1, newfid: 3, wname: vec![b"status".to_vec()] };
    let _ = rpc(&mut client_session, &mut export, &mut vfs, &mut factotum, wire::TWALK, 5, &Exts::default(), &walk);
    let open = Msg::Topen { fid: 3, mode: OREAD as u8 };
    let _ = rpc(&mut client_session, &mut export, &mut vfs, &mut factotum, wire::TOPEN, 6, &Exts::default(), &open);
    let read = Msg::Tread { fid: 3, offset: 0, count: 5 };
    assert_eq!(
        rpc(&mut client_session, &mut export, &mut vfs, &mut factotum, wire::TREAD, 7, &Exts::default(), &read),
        Msg::Rread { data: b"ASCII".to_vec() }
    );
    assert_eq!(vfs.opens, vec![OpenFormat::BINARY_V1, OpenFormat::Ascii]);
    assert_eq!(vfs.reads, vec![OpenFormat::BINARY_V1, OpenFormat::Ascii]);
}
