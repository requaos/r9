//! P5B NVMe burst journal and asynchronous drain gates (locked spec §§7.1–7.4,
//! 1 scope fences, 11 threat model; plan §11 P5B).
//!
//! GATE-VENUE (outstanding): these host gates exercise the safe block-device
//! seam with fault-injecting doubles.  A real #S/NVMe venue run (flush/FUA
//! ordering and hard power-cut recovery on hardware) remains a venue gate; #S
//! exposes FLUSH but does not itself provide journal semantics.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use port::burst::{
    BurstBuffer, BurstConfig, BurstError, LeaseIdentity, MNT_BURST_BUFFER, RecoveryAuthority,
    RecoveryCaller, RecoveryInterface, ReplayProof,
};
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts, LeaseFence, QidVolatility};
use port::chan::wire;
use port::devmnt::{Dialect, Mnt, MntIo, Negotiated};
use port::features::{FeaturePolicy, FEAT_BURST_FENCED_WRITES};
use port::fid::VolatilityClass;
use port::lease::{set_lease_wait_hook, LEASE_MODE_READ, LEASE_MODE_WRITE};
use port::ras::{self, RasEvent, RasEventKind, RasSink};

const FILE_PATH: u64 = 2;
const BLOCK: usize = 4096;
const CLIENT_ID: u32 = 1;
const LEASE_GEN: u64 = 7;

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_lease_wait_hook(|| std::thread::yield_now());
    guard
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

fn ext_frame(typ: u8, tag: u16, handle: [u8; 8], exts: &Exts, body: &[u8]) -> Vec<u8> {
    let mut tlvs = Vec::new();
    if exts.mask() != 0 {
        tlv::encode(exts, &mut tlvs);
    }
    let header = wire::Header {
        size: (28 + tlvs.len() + body.len()) as u32,
        typ,
        tag,
        flags: if body.is_empty() { 0 } else { wire::FrameFlags::HAS_PAYLOAD },
        fid_handle: handle,
        seq: 0,
        ext_mask: exts.mask(),
        ext_len: tlvs.len() as u16,
    };
    let mut hdr = [0u8; 28];
    header.encode(&mut hdr);
    let mut out = Vec::with_capacity(header.size as usize);
    out.extend_from_slice(&hdr);
    out.extend_from_slice(&tlvs);
    out.extend_from_slice(body);
    out
}

/// A fault-injecting block device with explicit flush/FUA durability.
struct SimDisk {
    blocks: usize,
    stable: Mutex<Vec<[u8; BLOCK]>>,
    cache: Mutex<Vec<[u8; BLOCK]>>,
    fail_flush: AtomicBool,
    fail_fua: AtomicBool,
    flushes: AtomicUsize,
    fua_writes: AtomicUsize,
}

fn as_dev(disk: &Arc<SimDisk>) -> Arc<dyn port::burst::BurstBlockDev> {
    Arc::clone(disk) as Arc<dyn port::burst::BurstBlockDev>
}

impl SimDisk {
    fn new(blocks: usize) -> Arc<SimDisk> {
        Arc::new(SimDisk {
            blocks,
            stable: Mutex::new(vec![[0u8; BLOCK]; blocks]),
            cache: Mutex::new(vec![[0u8; BLOCK]; blocks]),
            fail_flush: AtomicBool::new(false),
            fail_fua: AtomicBool::new(false),
            flushes: AtomicUsize::new(0),
            fua_writes: AtomicUsize::new(0),
        })
    }

    fn set_fail_flush(&self, fail: bool) {
        self.fail_flush.store(fail, Ordering::SeqCst);
    }

    fn set_fail_fua(&self, fail: bool) {
        self.fail_fua.store(fail, Ordering::SeqCst);
    }

    fn flushes(&self) -> usize {
        self.flushes.load(Ordering::SeqCst)
    }

    fn fua_writes(&self) -> usize {
        self.fua_writes.load(Ordering::SeqCst)
    }

    /// Hard power cut: unsynced cache contents disappear; committed stable
    /// blocks remain for a re-open.
    fn crash(&self) {
        let stable = self.stable.lock().unwrap();
        let mut cache = self.cache.lock().unwrap();
        *cache = stable.clone();
    }

    fn stable_block(&self, lba: u64) -> [u8; BLOCK] {
        self.stable.lock().unwrap()[lba as usize]
    }

    fn set_stable_block(&self, lba: u64, bytes: &[u8; BLOCK]) {
        self.stable.lock().unwrap()[lba as usize] = *bytes;
        self.cache.lock().unwrap()[lba as usize] = *bytes;
    }
}

impl port::burst::BurstBlockDev for SimDisk {
    fn block_size(&self) -> usize {
        BLOCK
    }

    fn block_count(&self) -> u64 {
        self.blocks as u64
    }

    fn read_blocks(&self, lba: u64, buf: &mut [u8]) -> core::result::Result<(), BurstError> {
        if buf.is_empty() || !buf.len().is_multiple_of(BLOCK) {
            return Err(BurstError::Io);
        }
        let start = lba as usize;
        let count = buf.len() / BLOCK;
        if lba.checked_add(count as u64).is_none_or(|end| end > self.blocks as u64) {
            return Err(BurstError::Io);
        }
        let cache = self.cache.lock().unwrap();
        for i in 0..count {
            buf[i * BLOCK..(i + 1) * BLOCK].copy_from_slice(&cache[start + i]);
        }
        Ok(())
    }

    fn write_blocks(&self, lba: u64, buf: &[u8], fua: bool) -> core::result::Result<(), BurstError> {
        if buf.is_empty() || !buf.len().is_multiple_of(BLOCK) {
            return Err(BurstError::Io);
        }
        let start = lba as usize;
        let count = buf.len() / BLOCK;
        if lba.checked_add(count as u64).is_none_or(|end| end > self.blocks as u64) {
            return Err(BurstError::Io);
        }
        if fua && self.fail_fua.load(Ordering::SeqCst) {
            return Err(BurstError::Io);
        }
        {
            let mut cache = self.cache.lock().unwrap();
            for i in 0..count {
                cache[start + i].copy_from_slice(&buf[i * BLOCK..(i + 1) * BLOCK]);
            }
        }
        if fua {
            let cache = self.cache.lock().unwrap();
            let mut stable = self.stable.lock().unwrap();
            for i in 0..count {
                stable[start + i] = cache[start + i];
            }
            self.fua_writes.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }

    fn flush(&self) -> core::result::Result<(), BurstError> {
        if self.fail_flush.load(Ordering::SeqCst) {
            return Err(BurstError::Io);
        }
        let cache = self.cache.lock().unwrap();
        let mut stable = self.stable.lock().unwrap();
        *stable = cache.clone();
        self.flushes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    typ: u8,
    tag: u16,
    message: Option<Msg>,
    fence: Option<LeaseFence>,
}

struct PeerState {
    outq: VecDeque<u8>,
    requests: Vec<RecordedRequest>,
    remote: Vec<u8>,
    lease_gen: u64,
    owner: u32,
    fail_writes: bool,
    fail_sync: bool,
    clunks: Vec<u32>,
}

impl Default for PeerState {
    fn default() -> PeerState {
        PeerState {
            outq: VecDeque::new(),
            requests: Vec::new(),
            remote: Vec::new(),
            lease_gen: LEASE_GEN,
            owner: CLIENT_ID,
            fail_writes: false,
            fail_sync: false,
            clunks: Vec::new(),
        }
    }
}

struct LocalPeer(Arc<Mutex<PeerState>>, bool);

impl MntIo for LocalPeer {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        let mut state = self.0.lock().unwrap();
        if !self.1 {
            assert_eq!(buf[4], wire::TVERSION);
            let tag = u16::from_le_bytes([buf[5], buf[6]]);
            let Msg::Tversion { msize, .. } =
                msg::decode_body(wire::TVERSION, &buf[7..]).expect("Tversion decodes")
            else {
                panic!("expected Tversion");
            };
            self.1 = true;
            let reply_body = body(&Msg::Rversion {
                msize: msize.min(8192),
                version: port::devmnt::VERSION_AEAD_LOCAL.to_vec(),
                epoch: Some(1),
                feature_mask: Some(FEAT_BURST_FENCED_WRITES),
            });
            state.outq.extend(plain_frame(wire::RVERSION, tag, &reply_body));
            return Ok(buf.len() as u64);
        }
        let header = wire::Header::decode(buf[..28].try_into().expect("extended header"));
        let tlv_end = 28 + header.ext_len as usize;
        let parsed = if header.ext_mask != 0 {
            tlv::parse(header.ext_mask, &buf[28..tlv_end]).expect("request TLVs parse")
        } else {
            Exts::default()
        };
        let request_body = &buf[tlv_end..header.size as usize];
        let message = msg::decode_body(header.typ, request_body).ok();
        state.requests.push(RecordedRequest {
            typ: header.typ,
            tag: header.tag,
            message: message.clone(),
            fence: parsed.lease_fence,
        });
        match header.typ {
            wire::TATTACH => {
                let reply = body(&Msg::Rattach { qid: port::dat::Qid { path: 1, vers: 0, typ: 0x80 } });
                state.outq.extend(ext_frame(wire::RATTACH, header.tag, [0u8; 8], &Exts::default(), &reply));
            }
            wire::TWALK => {
                let reply = body(&Msg::Rwalk {
                    wqid: vec![port::dat::Qid { path: FILE_PATH, vers: 0, typ: 0 }],
                });
                state.outq.extend(ext_frame(wire::RWALK, header.tag, [0u8; 8], &Exts::default(), &reply));
            }
            wire::TOPEN => {
                let mode = match message {
                    Some(Msg::Topen { mode, .. }) => mode,
                    _ => 0,
                };
                let granted = if mode == 0 { LEASE_MODE_READ } else { LEASE_MODE_WRITE };
                let exts = Exts {
                    qid_volatility: Some(QidVolatility {
                        class: VolatilityClass::Leased.as_byte(),
                        lease_gen: state.lease_gen,
                        granted_mode: granted,
                    }),
                    ..Exts::default()
                };
                let reply = body(&Msg::Ropen {
                    qid: port::dat::Qid { path: FILE_PATH, vers: 0, typ: 0 },
                    iounit: 4096,
                });
                state.outq.extend(ext_frame(wire::ROPEN, header.tag, header.fid_handle, &exts, &reply));
            }
            wire::TWRITE => {
                let (offset, data) = match &message {
                    Some(Msg::Twrite { offset, data, .. }) => (*offset, data.clone()),
                    _ => (0, Vec::new()),
                };
                let reject = if parsed.lease_fence.is_none() {
                    Some("lease fence required")
                } else {
                    let fence = parsed.lease_fence.unwrap();
                    if fence.client_id != state.owner {
                        Some("permission denied")
                    } else if fence.lease_generation < state.lease_gen {
                        Some("stale")
                    } else if fence.lease_generation > state.lease_gen {
                        Some("invalid lease generation")
                    } else if state.fail_writes {
                        Some("i/o error")
                    } else {
                        None
                    }
                };
                if let Some(ename) = reject {
                    let reply = body(&Msg::Rerror { ename: ename.as_bytes().to_vec() });
                    state.outq.extend(ext_frame(wire::RERROR, header.tag, header.fid_handle, &Exts::default(), &reply));
                } else {
                    let start = offset as usize;
                    let end = start + data.len();
                    if end > state.remote.len() {
                        state.remote.resize(end, 0);
                    }
                    state.remote[start..end].copy_from_slice(&data);
                    let reply = body(&Msg::Rwrite { count: data.len() as u32 });
                    state.outq.extend(ext_frame(wire::RWRITE, header.tag, header.fid_handle, &Exts::default(), &reply));
                }
            }
            wire::TSYNC => {
                let generation = match message {
                    Some(Msg::Tsync { lease_generation }) => lease_generation,
                    _ => 0,
                };
                let reject = if generation < state.lease_gen {
                    Some("stale")
                } else if generation > state.lease_gen {
                    Some("invalid lease generation")
                } else if state.fail_sync {
                    Some("i/o error")
                } else {
                    None
                };
                if let Some(ename) = reject {
                    let reply = body(&Msg::Rerror { ename: ename.as_bytes().to_vec() });
                    state.outq.extend(ext_frame(wire::RERROR, header.tag, header.fid_handle, &Exts::default(), &reply));
                } else {
                    let reply = body(&Msg::Rsync);
                    state.outq.extend(ext_frame(wire::RSYNC, header.tag, header.fid_handle, &Exts::default(), &reply));
                }
            }
            wire::TCLUNK => {
                let fid = match message {
                    Some(Msg::Tclunk { fid }) => fid,
                    _ => 0,
                };
                state.clunks.push(fid);
                let reply = body(&Msg::Rclunk);
                state.outq.extend(ext_frame(wire::RCLUNK, header.tag, header.fid_handle, &Exts::default(), &reply));
            }
            wire::RLEASE_ACK => {}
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

fn connect_mnt(state: Arc<Mutex<PeerState>>, client_id: u32) -> Arc<Mnt> {
    let r = Box::new(LocalPeer(Arc::clone(&state), false));
    let w = Box::new(LocalPeer(Arc::clone(&state), false));
    let policy = FeaturePolicy {
        offer: FEAT_BURST_FENCED_WRITES,
        required: FEAT_BURST_FENCED_WRITES,
    };
    let Negotiated::Extended(mnt) = Mnt::negotiate_dialect_with_policy(
        r,
        w,
        8192,
        Dialect::LocalExt,
        policy,
    )
    .expect("local ext negotiation with P5A feature")
    else {
        panic!("expected extended mount");
    };
    let mnt = Arc::new(mnt);
    mnt.set_client_id(client_id);
    mnt
}

fn local_mnt() -> (Arc<Mnt>, Arc<Mutex<PeerState>>) {
    let state = Arc::new(Mutex::new(PeerState::default()));
    let mnt = connect_mnt(Arc::clone(&state), CLIENT_ID);
    (mnt, state)
}

fn open_lease_file(mnt: &Arc<Mnt>) -> u32 {
    let (root, _) = mnt.attach(b"", b"").expect("attach");
    let (fid, qid) = mnt.walk(root, b"file").expect("walk");
    assert_eq!(qid.path, FILE_PATH);
    mnt.open(fid, 1).expect("open write");
    let info = mnt.fid_lease_info(fid).expect("client tracks fid lease");
    assert_eq!(info.granted_mode, LEASE_MODE_WRITE);
    fid
}

fn format_attach(mnt: &Arc<Mnt>, disk: Arc<SimDisk>, config: BurstConfig) -> Arc<BurstBuffer> {
    let buffer = BurstBuffer::format(as_dev(&disk), config).expect("format journal");
    mnt.set_mount_flags(MNT_BURST_BUFFER);
    mnt.attach_burst_buffer(Arc::clone(&buffer)).expect("attach burst buffer");
    buffer
}


fn push_revoke(state: &Arc<Mutex<PeerState>>, tag: u16, qid_path: u64, lease_gen: u64) {
    let message = Msg::TleaseRevoke {
        qid_path,
        lease_gen,
        target_mode: LEASE_MODE_WRITE,
        num_blocks: 1,
        block_ranges: vec![0, 0, 0, 0, 64, 0, 0, 0],
    };
    let frame = ext_frame(
        wire::TLEASE_REVOKE,
        tag,
        [0u8; 8],
        &Exts::default(),
        &body(&message),
    );
    state.lock().unwrap().outq.extend(frame);
}

struct CaptureRas(Arc<Mutex<Vec<RasEvent>>>);

impl RasSink for CaptureRas {
    fn deliver_ras_event(&self, event: RasEvent) -> bool {
        self.0.lock().unwrap().push(event);
        true
    }
}

struct TestAuthority {
    admin_uid: u32,
    id: u32,
    current: Mutex<BTreeMap<u64, (u32, u64)>>,
}

impl TestAuthority {
    fn new(current: &[(u64, u32, u64)]) -> Arc<TestAuthority> {
        let mut map = BTreeMap::new();
        for &(qid, client, lease_gen) in current {
            map.insert(qid, (client, lease_gen));
        }
        Arc::new(TestAuthority { admin_uid: 0, id: 42, current: Mutex::new(map) })
    }
}

impl RecoveryAuthority for TestAuthority {
    fn authority_id(&self) -> u32 {
        self.id
    }

    fn is_privileged(&self, caller: &RecoveryCaller) -> bool {
        caller.uid == self.admin_uid
    }

    fn prove_current(&self, proof: &ReplayProof) -> bool {
        if proof.observed_generation != proof.lease_generation {
            return false;
        }
        self.current
            .lock()
            .unwrap()
            .get(&proof.qid_path)
            .is_some_and(|&(client, lease_gen)| {
                client == proof.client_id && lease_gen == proof.lease_generation
            })
    }
}

fn lease_identity() -> LeaseIdentity {
    LeaseIdentity { client_id: CLIENT_ID, lease_generation: LEASE_GEN }
}

fn assert_kind5(events: &Arc<Mutex<Vec<RasEvent>>>, after: usize) -> usize {
    let events = events.lock().unwrap();
    let found = events[after..]
        .iter()
        .filter(|e| e.event_kind == RasEventKind::WritebackError)
        .count();
    assert!(found > 0, "expected a kind-5 WritebackError RAS event");
    events.len()
}

// ---------------------------------------------------------------------------
// Vertical tracer: persistent journaled write -> drain -> hard-kill recovery
// -> stale-generation rejection.
// ---------------------------------------------------------------------------

#[test]
fn aead_burst_vertical_tracer_journal_drain_recovery_stale() {
    let _serial = serial();
    let (mnt, state) = local_mnt();
    let disk = SimDisk::new(64);
    let buffer = format_attach(&mnt, Arc::clone(&disk), BurstConfig::new());
    let fid = open_lease_file(&mnt);
    let flush0 = disk.flushes();
    let fua0 = disk.fua_writes();

    // 1. Persistent local journal commit; no wire write yet.
    assert_eq!(mnt.write(fid, 0, b"vertical!").expect("journaled write"), 9);
    assert!(disk.flushes() > flush0, "uncommitted body was flushed before commit");
    assert!(disk.fua_writes() > fua0, "commit completed with FUA");
    assert_eq!(buffer.stats().pending_records, 1);
    assert!(state.lock().unwrap().requests.iter().all(|r| r.typ != wire::TWRITE));

    // 2. Asynchronous drain establishes remote write + durable sync.
    let step = mnt.burst_drain_step().expect("drain");
    assert_eq!(step.records_sent, 1);
    assert_eq!(step.syncs, 1);
    assert_eq!(step.records_durable, 1);
    assert_eq!(state.lock().unwrap().remote, b"vertical!");
    assert_eq!(buffer.stats().pending_records, 0);
    assert_eq!(buffer.stats().watermark, 1);

    // 3. Hard kill before the next drain: the committed record survives.
    assert_eq!(mnt.write(fid, 0, b"survived").expect("second journaled write"), 8);
    drop(mnt);
    drop(buffer);
    disk.crash();
    let (recovered, report) = BurstBuffer::open(as_dev(&disk), BurstConfig::new()).expect("reopen");
    assert_eq!(report.recovered, 1, "one committed undrained record recovered");
    assert_eq!(report.recovered_seqs, vec![2]);
    let pending = recovered.pending_for_qid(FILE_PATH);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].data, b"survived");
    assert_eq!(pending[0].identity, lease_identity());
    let pending_seq = pending[0].seq;

    // Attach the recovered journal to a fresh mount with a fresh fid lease.
    let mnt2 = connect_mnt(Arc::clone(&state), CLIENT_ID);
    let fid2 = open_lease_file(&mnt2);
    mnt2.set_mount_flags(MNT_BURST_BUFFER);
    mnt2.attach_burst_buffer(Arc::clone(&recovered)).expect("attach recovered");
    let step = mnt2.burst_drain_step().expect("recovered drain");
    assert_eq!(step.records_sent, 1);
    assert_eq!(&state.lock().unwrap().remote[..8], b"survived");
    assert_eq!(recovered.stats().pending_records, 0);
    assert_eq!(recovered.stats().watermark, pending_seq);

    // 4. Stale-generation rejection: the old journal record never lands over
    // the new owner.
    assert_eq!(mnt2.write(fid2, 0, b"stale-local").expect("old-gen journaled write"), 11);
    {
        let mut st = state.lock().unwrap();
        st.lease_gen = 8;
        st.owner = 2;
        st.remote = b"new-owner".to_vec();
    }
    let outcome = mnt2.burst_drain_step().expect("stale step is a quarantine decision");
    assert_eq!(outcome.records_sent, 0);
    assert_eq!(outcome.records_quarantined, 1);
    assert_eq!(state.lock().unwrap().remote, b"new-owner");
    let q = recovered.quarantined();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].identity, lease_identity());
    assert_eq!(q[0].qid_path, FILE_PATH);
    assert!(q[0].error.contains("stale") || q[0].error.contains("permission"));
    assert!(mnt2.sticky_writeback_error(fid2).is_some());
    assert!(mnt2.write(fid2, 0, b"no").is_err(), "invalidated lease rejects writes");
}

// ---------------------------------------------------------------------------
// Eight P5B gates
// ---------------------------------------------------------------------------

#[test]
fn aead_lease_burst_buffer_flushes_before_revoke_ack() {
    let _serial = serial();
    let (mnt, state) = local_mnt();
    let disk = SimDisk::new(64);
    let buffer = format_attach(&mnt, disk, BurstConfig::new());
    let fid = open_lease_file(&mnt);
    assert_eq!(mnt.write(fid, 0, b"burst-payload").expect("local commit"), 13);
    {
        let st = state.lock().unwrap();
        assert!(st.requests.iter().all(|r| r.typ != wire::TWRITE && r.typ != wire::TSYNC));
    }
    assert_eq!(buffer.stats().pending_records, 1);

    push_revoke(&state, 0x8201, FILE_PATH, LEASE_GEN);
    let _ = mnt.poll_idle_callbacks();
    let st = state.lock().unwrap();
    let write_at = st
        .requests
        .iter()
        .position(|r| r.typ == wire::TWRITE)
        .expect("drained Twrite");
    let sync_at = st
        .requests
        .iter()
        .position(|r| r.typ == wire::TSYNC)
        .expect("barrier Tsync");
    let ack_at = st
        .requests
        .iter()
        .position(|r| r.typ == wire::RLEASE_ACK)
        .expect("revoke acknowledgement");
    assert!(write_at < sync_at, "journaled range drains before Tsync");
    assert!(sync_at < ack_at, "Tsync completes before RleaseAck");
    assert_eq!(st.remote, b"burst-payload");
    let fence = st.requests[write_at].fence.expect("drain carries explicit fence");
    assert_eq!(fence, LeaseFence { client_id: CLIENT_ID, lease_generation: LEASE_GEN });
    match &st.requests[sync_at].message {
        Some(Msg::Tsync { lease_generation }) => assert_eq!(*lease_generation, LEASE_GEN),
        other => panic!("expected Tsync, got {other:?}"),
    }
    match &st.requests[ack_at].message {
        Some(Msg::RleaseAck { qid_path, lease_gen, client_status }) => {
            assert_eq!((*qid_path, *lease_gen, *client_status), (FILE_PATH, LEASE_GEN, 0));
        }
        other => panic!("expected RleaseAck, got {other:?}"),
    }
    assert_eq!(st.requests[ack_at].tag, 0x8201);
    assert_eq!(buffer.stats().pending_records, 0, "durable commit reclaims the record");
    assert_eq!(buffer.stats().watermark, 1);
}

#[test]
fn aead_burst_rwrite_waits_for_persistent_local_commit() {
    let _serial = serial();
    let (mnt, state) = local_mnt();
    let disk = SimDisk::new(64);
    let buffer = format_attach(&mnt, Arc::clone(&disk), BurstConfig::new());
    let fid = open_lease_file(&mnt);
    let flush0 = disk.flushes();
    let fua0 = disk.fua_writes();

    // A flush failure fails the application write with no local success.
    disk.set_fail_flush(true);
    assert!(mnt.write(fid, 0, b"flush-fail").is_err());
    assert_eq!(buffer.stats().pending_records, 0);
    assert!(mnt.dirty_ranges(fid).is_empty());
    assert_eq!(disk.fua_writes(), fua0, "no commit marker without the body flush");
    assert!(state.lock().unwrap().requests.iter().all(|r| r.typ != wire::TWRITE));

    // A failed FUA commit also yields no local Rwrite success.
    disk.set_fail_flush(false);
    disk.set_fail_fua(true);
    assert!(mnt.write(fid, 0, b"fua-fail").is_err());
    assert_eq!(buffer.stats().pending_records, 0);
    assert_eq!(disk.fua_writes(), fua0);
    assert!(state.lock().unwrap().requests.iter().all(|r| r.typ != wire::TWRITE));

    // Success is synthesized only after explicit flush + durable FUA commit.
    disk.set_fail_fua(false);
    let count = mnt.write(fid, 0, b"durable").expect("persistent local commit");
    assert_eq!(count, 7);
    assert!(disk.flushes() > flush0);
    assert_eq!(disk.fua_writes(), fua0 + 1);
    assert_eq!(buffer.stats().pending_records, 1);
    assert!(state.lock().unwrap().requests.iter().all(|r| r.typ != wire::TWRITE));

    let (reopened, report) = BurstBuffer::open(as_dev(&disk), BurstConfig::new()).expect("reopen");
    assert_eq!(report.recovered, 1);
    let pending = reopened.pending_for_qid(FILE_PATH);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].offset, 0);
    assert_eq!(pending[0].data, b"durable");
    assert_eq!(pending[0].identity, lease_identity());
}

#[test]
fn aead_burst_stale_generation_never_overwrites_new_owner() {
    let _serial = serial();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::new(CaptureRas(Arc::clone(&captured)));
    assert!(ras::register_ras_sink(sink.clone()));
    let _sink = sink;

    let (mnt, state) = local_mnt();
    let disk = SimDisk::new(64);
    let buffer = format_attach(&mnt, disk, BurstConfig::new());
    let fid = open_lease_file(&mnt);
    assert_eq!(mnt.write(fid, 0, b"old").expect("old-owner journaled write"), 3);

    {
        let mut st = state.lock().unwrap();
        st.lease_gen = 8;
        st.owner = 2;
        st.remote = b"new-owner".to_vec();
    }
    let ras_before = captured.lock().unwrap().len();
    let outcome = mnt.burst_drain_step().expect("stale is quarantined");
    assert_eq!(outcome.records_sent, 0);
    assert_eq!(outcome.records_quarantined, 1);
    assert_eq!(state.lock().unwrap().remote, b"new-owner");
    let quarantined = buffer.quarantined();
    assert_eq!(quarantined.len(), 1);
    assert_eq!(quarantined[0].qid_path, FILE_PATH);
    assert_eq!(quarantined[0].identity, lease_identity());
    assert_eq!((quarantined[0].offset, quarantined[0].len), (0, 3));
    assert!(quarantined[0].error.contains("stale") || quarantined[0].error.contains("permission"));
    assert!(mnt.sticky_writeback_error(fid).is_some());
    assert_kind5(&captured, ras_before);
    assert!(mnt.write(fid, 0, b"x").is_err(), "stale lease rejects local completion");
    assert_eq!(buffer.stats().pending_records, 0, "quarantined range is not drained");
    assert_eq!(buffer.stats().quarantined_records, 1);

    // A read-only shared lease is not a valid ExclusiveWrite grant.
    let (mnt2, state2) = local_mnt();
    let disk2 = SimDisk::new(64);
    let buffer2 = format_attach(&mnt2, disk2, BurstConfig::new());
    let (root, _) = mnt2.attach(b"", b"").expect("attach");
    let (rfid, _) = mnt2.walk(root, b"file").expect("walk");
    mnt2.open(rfid, 0).expect("open read");
    assert_eq!(mnt2.fid_lease_info(rfid).unwrap().granted_mode, LEASE_MODE_READ);
    assert!(mnt2.write(rfid, 0, b"no-grant").is_err());
    assert_eq!(buffer2.stats().pending_records, 0);
    assert!(state2.lock().unwrap().requests.iter().all(|r| r.typ != wire::TWRITE));
}

#[test]
fn aead_burst_revoke_timeout_quarantines_without_false_ack() {
    let _serial = serial();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::new(CaptureRas(Arc::clone(&captured)));
    assert!(ras::register_ras_sink(sink.clone()));
    let _sink = sink;

    // A revoke barrier that fails (timeout/no durable sync) never emits a
    // success RleaseAck and quarantines the undrained range.
    let (mnt, state) = local_mnt();
    let disk = SimDisk::new(64);
    let buffer = format_attach(&mnt, disk, BurstConfig::new());
    let fid = open_lease_file(&mnt);
    assert_eq!(mnt.write(fid, 0, b"data").expect("journaled"), 4);
    state.lock().unwrap().fail_sync = true;
    let ras_before = captured.lock().unwrap().len();
    push_revoke(&state, 0x8233, FILE_PATH, LEASE_GEN);
    let _ = mnt.poll_idle_callbacks();
    {
        let st = state.lock().unwrap();
        assert!(st.requests.iter().any(|r| r.typ == wire::TSYNC), "barrier attempted Tsync");
        assert!(st.requests.iter().all(|r| r.typ != wire::RLEASE_ACK), "no false ack on timeout");
    }
    assert!(mnt.sticky_writeback_error(fid).is_some());
    assert_kind5_helper(&captured, ras_before);
    let q = buffer.quarantined();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].identity, lease_identity());
    assert!(!q[0].error.is_empty());
    assert_eq!(buffer.stats().pending_records, 0);
    assert!(mnt.write(fid, 0, b"more").is_err(), "timed-out lease is fenced locally");

    // Explicit revoke timeout quarantines and exposes metadata through the
    // privileged recovery interface.
    let (mnt2, state2) = local_mnt();
    let disk2 = SimDisk::new(64);
    let buffer2 = format_attach(&mnt2, disk2, BurstConfig::new());
    let fid2 = open_lease_file(&mnt2);
    assert_eq!(mnt2.write(fid2, 4, b"range").expect("journaled"), 5);
    let n = mnt2.on_lease_revoke_timeout(FILE_PATH, LEASE_GEN).expect("timeout");
    assert_eq!(n, 1);
    assert!(state2.lock().unwrap().requests.iter().all(|r| r.typ != wire::RLEASE_ACK));
    let q = buffer2.quarantined();
    assert_eq!(q.len(), 1);
    let entry = q[0].clone();
    assert_eq!(entry.identity, lease_identity());
    assert_eq!((entry.offset, entry.len), (4, 5));
    assert!(entry.error.contains("revoke"));
    let seq = entry.seq;

    let authority = TestAuthority::new(&[(FILE_PATH, CLIENT_ID, LEASE_GEN)]);
    let denied = RecoveryInterface::new(
        Arc::clone(&buffer2),
        Arc::clone(&authority) as Arc<dyn RecoveryAuthority>,
        RecoveryCaller { uid: 9 },
    );
    assert_eq!(denied.list_quarantine(), Err(BurstError::Permission));
    let recovery = RecoveryInterface::new(
        Arc::clone(&buffer2),
        Arc::clone(&authority) as Arc<dyn RecoveryAuthority>,
        RecoveryCaller { uid: 0 },
    );
    assert_eq!(recovery.list_quarantine().expect("privileged list"), vec![entry.clone()]);

    // A proof claiming a newer authoritative generation, or a denied proof,
    // must not replay over a newer writer.
    let newer = ReplayProof {
        authority_id: 42,
        qid_path: FILE_PATH,
        client_id: CLIENT_ID,
        lease_generation: LEASE_GEN,
        observed_generation: LEASE_GEN + 1,
    };
    assert_eq!(recovery.replay(seq, &newer), Err(BurstError::NoAuthority));
    assert_eq!(buffer2.quarantined().len(), 1);
    authority.current.lock().unwrap().insert(FILE_PATH, (2, 8));
    let proof = ReplayProof {
        authority_id: 42,
        qid_path: FILE_PATH,
        client_id: CLIENT_ID,
        lease_generation: LEASE_GEN,
        observed_generation: LEASE_GEN,
    };
    assert_eq!(recovery.replay(seq, &proof), Err(BurstError::NoAuthority));
    assert_eq!(buffer2.quarantined().len(), 1);

    // Current authority proof requeues the range; a fresh valid mount drains it.
    authority.current.lock().unwrap().insert(FILE_PATH, (CLIENT_ID, LEASE_GEN));
    recovery.replay(seq, &proof).expect("authoritative replay");
    assert!(buffer2.quarantined().is_empty());
    assert_eq!(buffer2.stats().pending_records, 1);
    let outcome = mnt2.burst_drain_step().expect("replayed drain on same mount");
    assert_eq!(outcome.records_sent, 1);
    assert_eq!(outcome.records_durable, 1);
    assert_eq!(state2.lock().unwrap().remote, b"\0\0\0\0range");
}

// helper alias kept separate to avoid shadowing the early return helper
fn assert_kind5_helper(events: &Arc<Mutex<Vec<RasEvent>>>, after: usize) -> usize {
    assert_kind5(events, after)
}

#[test]
fn aead_burst_crash_recovers_or_quarantines_every_committed_record() {
    let _serial = serial();
    let cfg = BurstConfig::new();
    let disk = SimDisk::new(64);
    let journal = BurstBuffer::format(as_dev(&disk), cfg.clone()).expect("format");
    let id = lease_identity();
    assert_eq!(journal.append_write(id, 10, 0, b"one").expect("seq1"), 1);
    assert_eq!(journal.append_write(id, 10, 3, b"two").expect("seq2"), 2);
    assert_eq!(journal.append_write(id, 11, 7, b"three").expect("seq3"), 3);

    // Failed FUA leaves a flushed uncommitted partial record after the hard kill.
    disk.set_fail_fua(true);
    assert!(journal.append_write(id, 10, 0, b"partial").is_err());
    disk.set_fail_fua(false);
    disk.crash();
    drop(journal);

    let (reopened, report) = BurstBuffer::open(as_dev(&disk), cfg.clone()).expect("recover");
    assert_eq!(report.recovered, 3);
    assert_eq!(report.recovered_seqs, vec![1, 2, 3]);
    assert!(report.ignored_uncommitted >= 1, "partial last record ignored: {report:?}");
    assert_eq!(reopened.pending_for_qid(10).len(), 2);
    assert_eq!(reopened.pending_for_qid(11).len(), 1);
    assert_eq!(reopened.pending_for_qid(10)[1].offset, 3);
    drop(reopened);

    // Idempotent re-open.
    let (reopened2, report2) = BurstBuffer::open(as_dev(&disk), cfg.clone()).expect("recover2");
    assert_eq!(report2.recovered_seqs, vec![1, 2, 3]);
    drop(reopened2);

    // Torn commit: checksum fails, the record is not accepted as committed.
    let slots = (64u64 - 2) / 2;
    let lba3 = 2 + ((3 - 1) % slots) * 2;
    let mut torn = disk.stable_block(lba3);
    torn[200] ^= 0xff;
    disk.set_stable_block(lba3, &torn);
    disk.crash();
    let (reconciled, report3) = BurstBuffer::open(as_dev(&disk), cfg.clone()).expect("recover torn");
    assert_eq!(report3.recovered_seqs, vec![1, 2]);
    assert!(report3.corrupt_records >= 1, "torn commit counted corrupt");
    drop(reconciled);

    // Reclamation only after Durable Commit, persisted through the watermark.
    let disk2 = SimDisk::new(64);
    let journal2 = BurstBuffer::format(as_dev(&disk2), cfg.clone()).expect("format2");
    assert_eq!(journal2.append_write(id, 20, 0, b"a").expect("a"), 1);
    assert_eq!(journal2.append_write(id, 20, 1, b"b").expect("b"), 2);
    assert_eq!(journal2.mark_durable_for_qid(20, 1).expect("durable1"), 1);
    assert_eq!(journal2.stats().watermark, 1);
    assert_eq!(journal2.stats().pending_records, 1);
    disk2.crash();
    drop(journal2);
    let (after_reclaim, report4) = BurstBuffer::open(as_dev(&disk2), cfg.clone()).expect("reopen reclaimed");
    assert_eq!(report4.recovered_seqs, vec![2]);
    assert_eq!(after_reclaim.stats().watermark, 1);
    assert_eq!(
        after_reclaim.mark_durable_for_qid(20, 2).expect("durable2"),
        1
    );
    assert_eq!(after_reclaim.stats().watermark, 2);
    assert_eq!(after_reclaim.stats().pending_records, 0);
    assert_eq!(after_reclaim.append_write(id, 20, 2, b"c").expect("reuse slot"), 3);

    // Untrusted superblock metadata is strictly validated.
    let disk3 = SimDisk::new(64);
    let journal3 = BurstBuffer::format(as_dev(&disk3), cfg.clone()).expect("format3");
    drop(journal3);
    let mut bad = disk3.stable_block(0);
    bad[0..8].copy_from_slice(b"R9BSUP01");
    bad[8..12].copy_from_slice(&99u32.to_le_bytes());
    disk3.set_stable_block(0, &bad);
    let mut bad1 = disk3.stable_block(1);
    bad1[0..8].copy_from_slice(b"R9BSUP01");
    bad1[8..12].copy_from_slice(&99u32.to_le_bytes());
    disk3.set_stable_block(1, &bad1);
    disk3.crash();
    assert!(BurstBuffer::open(as_dev(&disk3), cfg).is_err(), "bad superblock rejected");
}

#[test]
fn aead_burst_overlapping_writes_preserve_order() {
    let _serial = serial();
    let (mnt, state) = local_mnt();
    let disk = SimDisk::new(64);
    let buffer = format_attach(&mnt, disk, BurstConfig::new());
    let fid = open_lease_file(&mnt);
    assert_eq!(mnt.write(fid, 0, b"AAAA").expect("w1"), 4);
    assert_eq!(mnt.write(fid, 2, b"BBBB").expect("w2"), 4);
    assert_eq!(mnt.write(fid, 1, b"CC").expect("w3"), 2);

    let batch = buffer.next_drain_batch().expect("batch");
    let offsets: Vec<u64> = batch.records.iter().map(|r| r.offset).collect();
    assert_eq!(offsets, vec![0, 2, 1], "journal preserves overlapping-write order");

    let outcome = mnt.burst_drain_step().expect("drain");
    assert_eq!(outcome.records_sent, 3);
    assert_eq!(outcome.syncs, 1);
    assert_eq!(outcome.records_durable, 3);
    let st = state.lock().unwrap();
    let remote_offsets: Vec<u64> = st
        .requests
        .iter()
        .filter_map(|r| match &r.message {
            Some(Msg::Twrite { offset, .. }) if r.typ == wire::TWRITE => Some(*offset),
            _ => None,
        })
        .collect();
    assert_eq!(remote_offsets, vec![0, 2, 1]);
    assert_eq!(st.remote, b"ACCBBB");
    drop(st);
    assert_eq!(buffer.stats().pending_records, 0);
    assert_eq!(buffer.stats().watermark, 3);

    // Generation-fenced batches never combine identities or reorder ranges.
    let disk2 = SimDisk::new(64);
    let journal = BurstBuffer::format(as_dev(&disk2), BurstConfig::new()).expect("format");
    let old = LeaseIdentity { client_id: 1, lease_generation: 7 };
    let new = LeaseIdentity { client_id: 2, lease_generation: 8 };
    journal.append_write(old, 10, 0, b"o1").unwrap();
    journal.append_write(old, 10, 1, b"o2").unwrap();
    journal.append_write(new, 10, 0, b"n1").unwrap();
    journal.append_write(new, 11, 0, b"n2").unwrap();
    let b1 = journal.next_drain_batch().expect("b1");
    assert_eq!(b1.identity, old);
    assert_eq!(b1.records.len(), 2);
    assert_eq!(b1.qid_path, 10);
    journal.mark_durable_for_qid(10, 2).expect("durable old");
    let b2 = journal.next_drain_batch().expect("b2");
    assert_eq!(b2.identity, new);
    assert_eq!(b2.records.len(), 1, "different qid ends the generation batch");
    assert_eq!(b2.qid_path, 10);
    journal.mark_durable_for_qid(10, 3).expect("durable new qid10");
    let b3 = journal.next_drain_batch().expect("b3");
    assert_eq!(b3.identity, new);
    assert_eq!(b3.qid_path, 11);
}

#[test]
fn aead_burst_sync_close_and_ras_surface_sticky_errors() {
    let _serial = serial();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::new(CaptureRas(Arc::clone(&captured)));
    assert!(ras::register_ras_sink(sink.clone()));
    let _sink = sink;
    let (mnt, state) = local_mnt();
    let disk = SimDisk::new(64);
    let buffer = format_attach(&mnt, disk, BurstConfig::new());
    let fid = open_lease_file(&mnt);
    assert_eq!(mnt.write(fid, 0, b"payload").expect("journaled"), 7);

    // Drain transport failure: sticky error + RAS kind 5, journal retained.
    state.lock().unwrap().fail_writes = true;
    let ras_before = captured.lock().unwrap().len();
    assert!(mnt.burst_drain_step().is_err());
    assert!(mnt.sticky_writeback_error(fid).is_some());
    assert_eq!(buffer.stats().pending_records, 1, "journal retained for recovery");
    assert_eq!(buffer.stats().watermark, 0);
    assert!(state.lock().unwrap().remote.is_empty());
    let ras_after = assert_kind5(&captured, ras_before);

    // Tsync and dirty-close surface the sticky error; failed close emits no Tclunk.
    assert!(mnt.sync(fid).is_err());
    assert!(mnt.clunk(fid).is_err());
    {
        let st = state.lock().unwrap();
        assert!(st.requests.iter().all(|r| r.typ != wire::TCLUNK), "no wire Tclunk on failed barrier");
        assert!(st.clunks.is_empty());
    }
    assert!(mnt.sticky_writeback_error(fid).is_some());
    assert!(mnt.fid_lease_info(fid).is_some(), "local handle retained");
    assert_eq!(buffer.stats().pending_records, 1);

    // Remote write accepted but Tsync fails: still sticky, no reclamation.
    state.lock().unwrap().fail_writes = false;
    state.lock().unwrap().fail_sync = true;
    assert!(mnt.sync(fid).is_err());
    assert!(mnt.sticky_writeback_error(fid).is_some());
    assert_eq!(state.lock().unwrap().remote, b"payload");
    assert_eq!(buffer.stats().pending_records, 1);
    assert_eq!(buffer.stats().watermark, 0);
    let ras_after2 = assert_kind5(&captured, ras_after);

    // Recovery clears sticky/dirty and reclaims only after Durable Commit.
    state.lock().unwrap().fail_sync = false;
    mnt.sync(fid).expect("durable sync after recovery");
    assert!(mnt.sticky_writeback_error(fid).is_none());
    assert!(mnt.dirty_ranges(fid).is_empty());
    assert_eq!(buffer.stats().pending_records, 0);
    assert_eq!(buffer.stats().watermark, 1);
    mnt.clunk(fid).expect("clean close emits Tclunk");
    assert!(state.lock().unwrap().clunks.contains(&fid));
    let _ = ras_after2;
}

#[test]
fn aead_burst_capacity_and_backpressure_are_bounded() {
    let _serial = serial();
    let (mnt, state) = local_mnt();
    let disk = SimDisk::new(64);
    let cfg = BurstConfig::with_capacity(2, 8).with_batch_limits(1, 8);
    let buffer = format_attach(&mnt, disk, cfg);
    let fid = open_lease_file(&mnt);
    assert_eq!(mnt.write(fid, 0, b"1234").expect("w1"), 4);
    assert_eq!(mnt.write(fid, 4, b"5678").expect("w2"), 4);
    let err = mnt.write(fid, 8, b"90").expect_err("capacity backpressure");
    assert!(err.contains("full"), "backpressure error: {err}");
    assert_eq_stats(&buffer, 2, 8);
    assert!(state.lock().unwrap().requests.iter().all(|r| r.typ != wire::TWRITE));

    // Bounded drain step sends at most batch_records (=1) before syncing.
    let step = mnt.burst_drain_step().expect("bounded drain");
    assert_eq!(step.records_sent, 1);
    assert_eq!(step.syncs, 1);
    assert_eq!(step.records_durable, 1);
    assert_eq!(buffer.stats().pending_records, 1);
    assert_eq!(state.lock().unwrap().remote, b"1234");
    assert_eq!(mnt.write(fid, 8, b"abcd").expect("reclaimed slot reused"), 4);
    assert!(mnt.write(fid, 12, b"x").is_err(), "bounded again");
    assert_eq!(buffer.stats().pending_records, 2);

    // Finish draining in order; final content reflects overlapping order.
    let _ = mnt.burst_drain_step().expect("drain2");
    let step = mnt.burst_drain_step().expect("drain3");
    assert_eq!(step.records_sent, 1);
    assert_eq!(buffer.stats().pending_records, 0);
    assert_eq!(state.lock().unwrap().remote, b"12345678abcd");

    // A revocation barrier queued for the worker is serviced before the
    // normal drain batch.
    assert_eq!(mnt.write(fid, 0, b"prio").expect("journal"), 4);
    buffer.note_revoke_barrier(FILE_PATH, lease_identity()).expect("barrier");
    let outcome = mnt.burst_drain_step().expect("priority drain");
    assert_eq!(outcome.barriers, 1);
    assert_eq!(outcome.records_sent, 1);
    assert_eq!(outcome.syncs, 1);
    assert_eq!(buffer.stats().pending_records, 0);
    assert_eq!(buffer.stats().priority_barriers, 0);

    // The worker's priority barrier queue is bounded too.
    let disk2 = SimDisk::new(64);
    let cfg2 = BurstConfig::with_capacity(8, 1024).with_priority_bound(2);
    let journal = BurstBuffer::format(as_dev(&disk2), cfg2).expect("format2");
    let id = lease_identity();
    journal.append_write(id, 10, 0, b"normal").unwrap();
    journal.note_revoke_barrier(10, id).expect("barrier1");
    journal.note_revoke_barrier(11, id).expect("barrier2");
    assert_eq!(journal.note_revoke_barrier(12, id), Err(BurstError::Full));
    assert_eq!(journal.stats().priority_barriers, 2);
    let barrier = journal.pop_priority_barrier().expect("priority1");
    assert_eq!(barrier.qid_path, 10);
    assert_eq!(journal.stats().priority_barriers, 1);

    // A bounded graph of drain targets is safe to step without deadlock.
    let _ = port::burst::step_drain_targets();
}

fn assert_eq_stats(buffer: &Arc<BurstBuffer>, records: usize, bytes: usize) {
    let stats = buffer.stats();
    assert_eq!(stats.pending_records, records);
    assert_eq!(stats.pending_bytes, bytes);
    assert!(stats.pending_records <= stats.max_records);
    assert!(stats.pending_bytes <= stats.max_bytes);
    assert_eq!(stats.max_records, 2);
    assert_eq!(stats.max_bytes, 8);
}



#[test]
fn aead_burst_operation_identity_survives_recovery_and_legacy_quarantines() {
    let _serial = serial();
    let cfg = BurstConfig::new();
    let disk = SimDisk::new(64);
    let journal = BurstBuffer::format(as_dev(&disk), cfg.clone()).expect("format");
    let id = lease_identity();
    let key1 = port::operation::OperationKey {
        export_id: [0xe1; 16],
        logical_session_id: [0xe2; 16],
        operation_id: [0x11; 16],
    };
    let key2 = port::operation::OperationKey {
        export_id: [0xe1; 16],
        logical_session_id: [0xe2; 16],
        operation_id: [0x22; 16],
    };
    let fp1 = [0xa1; 32];
    let fp2 = [0xa2; 32];
    assert_eq!(
        journal
            .append_write_with_operation(id, 30, 0, b"one", key1, fp1)
            .expect("record1"),
        1
    );
    assert_eq!(
        journal
            .append_write_with_operation(id, 30, 3, b"two", key2, fp2)
            .expect("record2"),
        2
    );
    disk.crash();
    drop(journal);
    let (recovered, report) = BurstBuffer::open(as_dev(&disk), cfg.clone()).expect("reopen");
    assert_eq!(report.recovered_seqs, vec![1, 2]);
    let pending = recovered.pending_for_qid(30);
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].operation_key, Some(key1));
    assert_eq!(pending[0].operation_fingerprint, Some(fp1));
    assert_eq!(pending[1].operation_key, Some(key2));
    assert_eq!(pending[1].operation_fingerprint, Some(fp2));
    // Distinct operation IDs never coalesce into one drain batch.
    let batch = recovered.next_drain_batch().expect("batch1");
    assert_eq!(batch.records.len(), 1);
    assert_eq!(batch.records[0].operation_key, Some(key1));
    assert_eq!(recovered.mark_durable_for_qid(30, 1).expect("durable"), 1);
    let batch2 = recovered.next_drain_batch().expect("batch2");
    assert_eq!(batch2.records.len(), 1);
    assert_eq!(batch2.records[0].operation_key, Some(key2));
    drop(recovered);

    // A recovered version-1 (ID-less) record is quarantined, never assigned a
    // fresh operation ID or drained.
    let disk_legacy = SimDisk::new(64);
    let journal = BurstBuffer::format(as_dev(&disk_legacy), cfg.clone()).expect("format");
    drop(journal);
    let payload = b"old";
    let mut rec = vec![0u8; BLOCK * 2];
    rec[0..8].copy_from_slice(b"R9BREC01");
    rec[8..12].copy_from_slice(&1u32.to_le_bytes());
    rec[12..16].copy_from_slice(&0x434D_4954u32.to_le_bytes());
    rec[16..24].copy_from_slice(&1u64.to_le_bytes());
    rec[24..32].copy_from_slice(&7u64.to_le_bytes());
    rec[32..36].copy_from_slice(&1u32.to_le_bytes());
    rec[36..40].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    rec[40..48].copy_from_slice(&200u64.to_le_bytes());
    rec[128..128 + payload.len()].copy_from_slice(payload);
    let mut input: Vec<u8> = Vec::new();
    input.extend_from_slice(&rec[..64]);
    input.extend_from_slice(payload);
    let sum = crypto::mac::blake3_hash(&input);
    rec[64..96].copy_from_slice(&sum);
    disk_legacy.set_stable_block(2, &rec[..BLOCK].try_into().unwrap());
    disk_legacy.set_stable_block(3, &rec[BLOCK..].try_into().unwrap());
    disk_legacy.crash();
    let (legacy, report) =
        BurstBuffer::open(as_dev(&disk_legacy), cfg).expect("open legacy");
    assert!(report.recovered >= 1);
    assert!(legacy.pending_for_qid(200).is_empty());
    let q = legacy.quarantined();
    assert_eq!(q.len(), 1);
    assert_eq_legacy(q[0].error);
    assert_eq!(q[0].offset, 0);
    assert_eq!(q[0].len, 3);
}

fn assert_eq_legacy(error: &str) {
    assert!(error.contains("legacy") || error.contains("operation identity"), "error={error}");
}
