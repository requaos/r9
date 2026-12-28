//! Two-node cluster harness for the migration verification matrix.
//!
//! `cpu01` (`NodeId_A`) and `cpu02` (`NodeId_B`) are simulated compute nodes.
//! Both reach one shared `fossil01` (the `MemoryReclaimStore` the real
//! `Treclaim(LIVE_SWAP)` engine commits against plus the `LeaseTable` that
//! owns the reader cohorts) and one shared `venti01` content-addressed store.
//! Every byte that would cross a migration wire is accounted for here: RAM
//! pages, Venti-skipped immutable blocks, `Tlease_revoke` frames, lease
//! generation movement and rollback scrubs.
//!
//! The structs are deterministic and in-process, so the Tier-0 tests that use
//! them map one-to-one onto the Tier-1 QEMU and Tier-2 `minimega` scenarios in
//! `README.md`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use crypto::identity::Uid;

use ds::tpht::store::BoxedStore;
use fossil::fs::{Fs, FsOptions};
use migd::engine::{
    BeginRequest, MigrationConfig, MigrationOutcome, MigError, MigSource, MigTarget, ProcSnapshot,
    SessionStatus,
};
use migd::pager_stage::PageSeal;
use migd::sim::SimTarget;
use port::fid::{StatefulHandle, VolatilityClass};
use port::lease::LeaseTable;
use port::migration_wire::{
    RECLAIM_STATUS_COMMITTED, ReclaimSwapEntry, RreclaimBatchHdr, SnapFdRecord, TreclaimBatchHdr,
};
use port::reclaim_batch::{
    FidSnapshot, LeaseMode as ReclaimLeaseMode, MemoryReclaimStore, ReclaimCallerCtx,
    ReclaimStore, process_live_swap_batch,
};
use r9_infer::venti_weights::{BlockStore, Score};
use venti::blockdev::MemDevice;
use venti::format;
use venti::index::WORDS;
use venti::store::{OpenOptions, VentiStore};

/// `cpu01`, the migration source, named by its 32-hex Mesh `NodeId`.
pub const CPU01: &str = "cpu01";
/// `cpu02`, the migration destination.
pub const CPU02: &str = "cpu02";
/// The shared Fossil storage server.
pub const FOSSIL01: &str = "fossil01";
/// The shared Venti CAS server.
pub const VENTI01: &str = "venti01";

/// `NodeId_A`, the source node id the WireGuard/SecureRPC channel binds.
pub const NODE_ID_A: [u8; 16] = [0xA1; 16];
/// `NodeId_B`, the destination node id.
pub const NODE_ID_B: [u8; 16] = [0xB2; 16];

/// The source node's pooled 9P control connection.
pub const SRC_CLIENT_ID: u32 = 0x0A01;
/// The destination node's pooled connection.  A sibling tenant on `cpu02`
/// shares this connection, which is what makes cohort deduplication visible.
pub const DST_CLIENT_ID: u32 = 0x0B02;
/// The migrating principal (`larry`, uid 1001).
pub const PRINCIPAL_UID: u64 = 1001;
/// `larry`'s mesh certificate serial.
pub const SRC_CERT_SERIAL: u64 = 101;
/// `curly`'s mesh certificate serial.
pub const DST_CERT_SERIAL: u64 = 102;
/// The Fossil server epoch every handle carries.
pub const SERVER_EPOCH: u16 = 7;

/// The domain-separated key the `handoff_proof` is computed under.
pub const HANDOFF_KEY: [u8; 32] = [0x5A; 32];
/// The batch nonce the harness seeds every `Treclaim` with.
pub const HANDOFF_NONCE: u64 = 0x00C0_FFEE_0000_0001;

/// The shared read path pinned by the migrating process and its sibling.
pub const SHARED_QID: u64 = 0x0000_0001_0000_0101;
/// The exclusive-write path held by the migrating process.
pub const WRITER_QID: u64 = 0x0000_0001_0000_0201;

/// The reader FID the source process migrates.
pub const SHARED_HANDLE: StatefulHandle =
    StatefulHandle { slot_idx: 9, r#gen: 3, shard_id: 1, flags: 0, epoch: SERVER_EPOCH };
/// A second shared-reader FID on the same path, held by the `cpu02` sibling.
pub const SIBLING_HANDLE: StatefulHandle =
    StatefulHandle { slot_idx: 17, r#gen: 2, shard_id: 1, flags: 0, epoch: SERVER_EPOCH };
/// The exclusive-writer FID.
pub const WRITER_HANDLE: StatefulHandle =
    StatefulHandle { slot_idx: 10, r#gen: 5, shard_id: 1, flags: 0, epoch: SERVER_EPOCH };

/// One simulated compute node.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SimNode {
    pub name: &'static str,
    pub node_id: [u8; 16],
    pub client_id: u32,
    pub cert_serial: u64,
    pub free_ram_mb: u64,
    pub personas: Vec<&'static str>,
}

impl SimNode {
    pub fn cpu01() -> Self {
        Self {
            name: CPU01,
            node_id: NODE_ID_A,
            client_id: SRC_CLIENT_ID,
            cert_serial: SRC_CERT_SERIAL,
            free_ram_mb: 3072,
            personas: vec!["larry", "curly", "moe"],
        }
    }

    pub fn cpu02() -> Self {
        Self {
            name: CPU02,
            node_id: NODE_ID_B,
            client_id: DST_CLIENT_ID,
            cert_serial: DST_CERT_SERIAL,
            free_ram_mb: 4096,
            personas: vec!["curly", "moe", "bob"],
        }
    }
}

/// Exact byte counters for one cluster run.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WireCounters {
    /// Guest/process RAM bytes that crossed the migration wire.
    pub ram_bytes_sent: u64,
    /// 4 KiB RAM pages that crossed the migration wire (staged packets).
    pub ram_pages_sent: u64,
    /// Snapshot / metadata blob bytes carried by the R9PSNAP\0/R9GPUST1 lanes.
    pub metadata_bytes_sent: u64,
    /// Bytes elided because an immutable segment or weight blob lives in Venti.
    pub venti_skipped_bytes: u64,
    /// 4 KiB pages elided by the same rule.
    pub venti_skipped_pages: u64,
    /// `Opcode::Tlease_revoke (134)` frames the server emitted.
    pub tlease_revoke_frames: u64,
    /// The observed `lease_generation` movement across the cutover.
    pub lease_generation_before: u64,
    pub lease_generation_after: u64,
    pub lease_generation_delta: u64,
    /// Staged frames a rollback zeroized and freed.
    pub rollback_scrubs: u64,
    /// `Treclaim(LIVE_SWAP)` batches attempted / committed / aborted.
    pub reclaim_attempts: u64,
    pub reclaim_commits: u64,
    pub reclaim_aborts: u64,
    pub reclaim_entries_committed: u64,
    /// Keyed BLAKE3 handoff proofs the shared Fossil verified.
    pub handoff_proofs_verified: u64,
    /// Venti `StatelessCap` reopen RPCs; a live swap must issue none.
    pub venti_reopen_rpcs: u64,
    /// Peer FID records a rollback mutated; must stay zero.
    pub fid_mutations_on_abort: u64,
}

impl WireCounters {
    pub fn zero_forbidden(&self) -> bool {
        self.tlease_revoke_frames == 0
            && self.lease_generation_delta == 0
            && self.venti_reopen_rpcs == 0
            && self.fid_mutations_on_abort == 0
    }
}

/// The two-node cluster view an operator reads after a run.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ClusterMetrics {
    pub ram_mb: u64,
    pub venti_skipped_mb: u64,
    pub metadata_bytes: u64,
    pub tlease_revokes: u64,
    pub lease_generation_delta: u64,
    pub rollback_scrubs: u64,
    pub reclaim_commits: u64,
    pub reclaim_aborts: u64,
}

/// The shared `fossil01` server.
///
/// `reclaim` is the authoritative FID slab + lease state the M.4 batch engine
/// validates and commits against.  `leases` is the `LeaseTable` the same
/// server exposes to ordinary 9P clients, so the harness can prove a live swap
/// neither bumps a generation nor revokes a reader.  `fs` holds the pinned
/// files, which must read back unchanged after the handoff.
pub struct Fossil01 {
    pub reclaim: MemoryReclaimStore,
    pub leases: LeaseTable<BoxedStore<8>>,
    pub fs: Fs<MemDevice, BoxedStore<WORDS>>,
    pub shared_path: Vec<u8>,
    pub notes_path: Vec<u8>,
}

const FOSSIL_BYTES: usize = 64 * 1024 * 1024;
const FOSSIL_OPTIONS: FsOptions = FsOptions::new(64 * 1024 * 1024, 4 * 1024 * 1024);
const LEASE_BLOCKS: usize = 256;

fn principal_uid() -> Option<Uid> {
    Uid::new(PRINCIPAL_UID).ok()
}

impl Fossil01 {
    pub fn new() -> Self {
        let caller = ReclaimCallerCtx {
            src_client_id: SRC_CLIENT_ID,
            dst_client_id: DST_CLIENT_ID,
            dst_node_id: NODE_ID_B,
            principal_uid: principal_uid(),
            src_cert_serial: SRC_CERT_SERIAL,
            dst_cert_serial: DST_CERT_SERIAL,
        };
        let mut fs = Fs::format(MemDevice::new(FOSSIL_BYTES), FOSSIL_OPTIONS)
            .expect("format the fossil01 image");
        let shared_path = b"dev/spec.md".to_vec();
        let notes_path = b"pair_ab/notes.log".to_vec();
        fs.mkdir(b"dev").expect("fossil dev directory");
        fs.mkdir(b"pair_ab").expect("fossil pair_ab directory");
        fs.create(&shared_path).expect("create spec.md");
        fs.write(&shared_path, 0, b"Confidential_AB_spec_v1\n").expect("seed spec.md");
        fs.create(&notes_path).expect("create notes.log");
        fs.write(&notes_path, 0, b"pair_ab notes: live migration in progress\n")
            .expect("seed notes.log");
        Self {
            reclaim: MemoryReclaimStore::new(caller, SERVER_EPOCH),
            leases: LeaseTable::new(LEASE_BLOCKS).expect("lease table"),
            fs,
            shared_path,
            notes_path,
        }
    }

    /// Register one shared reader against both the reclaim slab and the lease
    /// table; returns the generation both now agree on.
    pub fn seed_reader(
        &mut self,
        handle: StatefulHandle,
        qid_path: u64,
        client_id: u32,
        now_ms: u64,
    ) -> u64 {
        let generation = self
            .leases
            .acquire_read(qid_path, client_id, now_ms)
            .expect("lease table read grant");
        self.reclaim.insert_leased_reader(handle, qid_path, client_id, principal_uid(), generation);
        generation
    }

    /// Register the exclusive writer; a solo writer never revokes and never
    /// bumps the generation.
    pub fn seed_writer(&mut self, handle: StatefulHandle, qid_path: u64, now_ms: u64) -> u64 {
        assert!(
            self.leases
                .upgrade_write(qid_path, SRC_CLIENT_ID, now_ms)
                .expect("lease table write grant")
                .is_none(),
            "a solo writer is granted without a revoke"
        );
        let generation = self.leases.record(qid_path).expect("writer lease record").lease_gen();
        self.reclaim.insert_leased_writer(
            handle,
            qid_path,
            SRC_CLIENT_ID,
            principal_uid(),
            generation,
        );
        generation
    }

    /// A volatile (no-lease) FID, e.g. the `#p` control handle.
    pub fn seed_volatile(&mut self, handle: StatefulHandle, qid_path: u64) {
        self.reclaim.insert_volatile(handle, qid_path, SRC_CLIENT_ID, principal_uid());
    }

    pub fn lease_generation(&self, qid_path: u64) -> u64 {
        self.leases.record(qid_path).map_or(0, |record| record.lease_gen())
    }

    pub fn reclaim_generation(&self, qid_path: u64) -> u64 {
        self.reclaim.lease_generation(qid_path).unwrap_or(0)
    }

    pub fn reader_cohort(&self, qid_path: u64) -> Vec<u32> {
        self.reclaim
            .sharers(qid_path)
            .map(|set| set.iter().collect())
            .unwrap_or_default()
    }

    pub fn read_shared(&mut self) -> Vec<u8> {
        let mut out = vec![0u8; 64];
        let n = self.fs.read(&self.shared_path, 0, &mut out).expect("read spec.md");
        out.truncate(n);
        out
    }

    pub fn file_fid(&self, handle: StatefulHandle) -> Option<FidSnapshot> {
        self.reclaim.inspect_fid(handle)
    }
}

impl Default for Fossil01 {
    fn default() -> Self {
        Self::new()
    }
}

/// The shared `venti01` content-addressed store.
pub struct Venti01 {
    pub store: VentiStore<MemDevice, BoxedStore<WORDS>>,
    pub blocks_put: u64,
    pub bytes_put: u64,
}

impl Venti01 {
    pub fn new() -> Self {
        let size = format::MIN_DEVICE_SIZE.max(16 * 1024 * 1024);
        let mut device = MemDevice::new(size as usize);
        format::format(&mut device).expect("format venti01");
        let (store, _report) = VentiStore::open_heap(
            device,
            OpenOptions { budget_bytes: 64 * 1024 * 1024, sizing: None },
        )
        .expect("open venti01");
        Self { store, blocks_put: 0, bytes_put: 0 }
    }

    pub fn put(&mut self, bytes: &[u8]) -> Score {
        let (score, fresh) = self.store.put_block(bytes).expect("venti01 put");
        if fresh {
            self.blocks_put = self.blocks_put.saturating_add(1);
            self.bytes_put = self.bytes_put.saturating_add(bytes.len() as u64);
        }
        score
    }

    pub fn get(&self, score: &Score) -> Vec<u8> {
        self.store.get_block(score).expect("venti01 get")
    }
}

impl Default for Venti01 {
    fn default() -> Self {
        Self::new()
    }
}

/// The M.4 batch engine's lease interest numbering.
pub use port::reclaim_batch::LeaseMode as BatchLeaseMode;

/// The destination session as the harness sees it after a run.  Captured
/// before [`ClusterTarget`] is dropped so tests can compare every staged page,
/// the shipped snapshot and the abort scrub count.
#[derive(Clone, Debug, Default)]
pub struct MigratedTarget {
    pub sid: Option<u32>,
    pub status: Option<SessionStatus>,
    pub snapshot: Option<ProcSnapshot>,
    /// Plaintext of every page the target can still resolve.
    pub pages: BTreeMap<u64, Vec<u8>>,
    pub reclaim_status: Option<u16>,
    pub committed_entries: u16,
    pub scrubbed_on_abort: u64,
    pub staged_bytes: u64,
}

/// One unified two-node cluster.
pub struct Cluster {
    pub a: SimNode,
    pub b: SimNode,
    pub fossil: Fossil01,
    pub venti: Venti01,
    pub counters: WireCounters,
    pub last_target: Option<MigratedTarget>,
}

impl Cluster {
    pub fn new() -> Self {
        Self {
            a: SimNode::cpu01(),
            b: SimNode::cpu02(),
            fossil: Fossil01::new(),
            venti: Venti01::new(),
            counters: WireCounters::default(),
            last_target: None,
        }
    }

    /// Seed the canonical M8-C1 FID set and return the shared-file lease
    /// generation: a migrating reader, a sibling tenant already pooled on
    /// `cpu02` reading the same path, an exclusive writer and a volatile
    /// control handle.
    pub fn seed_canonical_fids(&mut self) -> u64 {
        let shared = self.fossil.seed_reader(SHARED_HANDLE, SHARED_QID, SRC_CLIENT_ID, 1_000);
        self.fossil.seed_reader(SIBLING_HANDLE, SHARED_QID, DST_CLIENT_ID, 1_000);
        self.fossil.seed_writer(WRITER_HANDLE, WRITER_QID, 1_000);
        self.fossil.seed_volatile(
            StatefulHandle { slot_idx: 32, r#gen: 1, shard_id: 2, flags: 0, epoch: SERVER_EPOCH },
            0x0000_0001_0000_0301,
        );
        shared
    }

    /// Record the lease generation before a cutover window.
    pub fn watch_lease(&mut self, qid_path: u64) {
        let generation = self.fossil.lease_generation(qid_path);
        self.counters.lease_generation_before = generation;
        self.counters.lease_generation_after = generation;
    }

    /// Settle the lease generation window and the Venti-skip accounting.
    pub fn settle_lease(&mut self, qid_path: u64) {
        let after = self.fossil.lease_generation(qid_path);
        self.counters.lease_generation_after = after;
        self.counters.lease_generation_delta =
            after.saturating_sub(self.counters.lease_generation_before);
        self.counters.tlease_revoke_frames = self.counters.tlease_revoke_frames.max(u64::from(
            self.fossil.reclaim.revokes_emitted(),
        ));
    }

    /// Account every immutable byte of a segment table as Venti-elided.  The
    /// `/proc/<pid>/dirty` encoder refuses to report an immutable page, so
    /// these bytes are excluded at the device, long before the wire exists.
    pub fn account_immutable_segments(&mut self, segments: &[port::migration_wire::DirtySegmentDesc]) {
        for segment in segments {
            if segment.seg_flags & port::migration_wire::SEG_FLAG_VENTI_BACKED != 0 {
                self.counters.venti_skipped_pages = self
                    .counters
                    .venti_skipped_pages
                    .saturating_add(segment.page_count);
                self.counters.venti_skipped_bytes = self
                    .counters
                    .venti_skipped_bytes
                    .saturating_add(segment.page_count * 4096);
            }
        }
    }

    /// Run the `migd` five-phase engine with `fossil01` as the live-swap
    /// authority.
    pub fn migrate<S: MigSource>(
        &mut self,
        source: &mut S,
        cfg: &MigrationConfig,
    ) -> Result<MigrationOutcome, MigError> {
        let free_ram_mb = self.b.free_ram_mb;
        let ram_pages = source.ram_pages();
        let before_lease = self.fossil.lease_generation(SHARED_QID);
        let (outcome, captured) = {
            let target = SimTarget::new(source.arch(), free_ram_mb);
            let mut cluster_target = ClusterTarget {
                inner: target,
                reclaim: &mut self.fossil.reclaim,
                counters: &mut self.counters,
            };
            let outcome = migd::engine::migrate(source, &mut cluster_target, cfg);
            let sid = cluster_target.inner.sessions.keys().next_back().copied();
            let mut capture = MigratedTarget { sid, ..MigratedTarget::default() };
            if let Some(sid) = sid {
                capture.status = cluster_target.session_status(sid);
                if let Some(session) = cluster_target.inner.sessions.get(&sid) {
                    capture.snapshot = session.snapshot.clone();
                    capture.reclaim_status = Some(session.reclaim_status);
                    capture.committed_entries = session.committed_entries;
                    capture.scrubbed_on_abort = session.scrubbed_on_abort;
                    capture.staged_bytes = session.bytes_staged;
                }
                for vpage in 0..ram_pages {
                    if let Ok(Some(page)) = cluster_target.fault_decrypt(sid, vpage) {
                        capture.pages.insert(vpage, page.to_vec());
                    }
                }
            }
            (outcome, capture)
        };
        let after_lease = self.fossil.lease_generation(SHARED_QID);
        self.counters.lease_generation_before = before_lease;
        self.counters.lease_generation_after = after_lease;
        self.counters.lease_generation_delta = after_lease.saturating_sub(before_lease);
        self.counters.tlease_revoke_frames = self
            .counters
            .tlease_revoke_frames
            .max(u64::from(self.fossil.reclaim.revokes_emitted()));
        self.last_target = Some(captured);
        outcome
    }

    /// Record the metadata, weight-skip and (zero) RAM accounting for one
    /// `#G` stage migration.
    pub fn account_gpu_transfer(
        &mut self,
        metadata_bytes: u64,
        weight_bytes: u64,
        weight_pages: u64,
        ram_bytes: u64,
    ) {
        self.counters.metadata_bytes_sent =
            self.counters.metadata_bytes_sent.saturating_add(metadata_bytes);
        self.counters.venti_skipped_bytes =
            self.counters.venti_skipped_bytes.saturating_add(weight_bytes);
        self.counters.venti_skipped_pages =
            self.counters.venti_skipped_pages.saturating_add(weight_pages);
        self.counters.ram_bytes_sent = self.counters.ram_bytes_sent.saturating_add(ram_bytes);
        self.counters.ram_pages_sent = self
            .counters
            .ram_pages_sent
            .saturating_add(ram_bytes / 4096);
    }

    /// Record one `#V` migration's copied guest RAM and snapshot metadata.
    pub fn account_vm_transfer(&mut self, ram_bytes: u64, metadata_bytes: u64) {
        self.counters.ram_bytes_sent = self.counters.ram_bytes_sent.saturating_add(ram_bytes);
        self.counters.ram_pages_sent = self
            .counters
            .ram_pages_sent
            .saturating_add(ram_bytes / 4096);
        self.counters.metadata_bytes_sent =
            self.counters.metadata_bytes_sent.saturating_add(metadata_bytes);
    }

    /// Execute one `Treclaim(LIVE_SWAP)` batch directly against `fossil01`
    /// (used by the negative and writer-generation pins).
    pub fn treclaim(
        &mut self,
        batch: &TreclaimBatchHdr,
        entries: &[ReclaimSwapEntry],
    ) -> Result<RreclaimBatchHdr, String> {
        let mut raw = vec![0u8; TreclaimBatchHdr::LEN + entries.len() * ReclaimSwapEntry::LEN];
        batch.encode(&mut raw[..TreclaimBatchHdr::LEN]).map_err(|e| format!("{e:?}"))?;
        for (index, entry) in entries.iter().enumerate() {
            let offset = TreclaimBatchHdr::LEN + index * ReclaimSwapEntry::LEN;
            entry.encode(&mut raw[offset..offset + ReclaimSwapEntry::LEN])
                .map_err(|e| format!("{e:?}"))?;
        }
        let reply_raw = process_live_swap_batch(&raw, &HANDOFF_KEY, &mut self.fossil.reclaim);
        let reply = RreclaimBatchHdr::decode(&reply_raw).map_err(|e| format!("{e:?}"))?;
        self.counters.reclaim_attempts = self.counters.reclaim_attempts.saturating_add(1);
        if reply.status == RECLAIM_STATUS_COMMITTED {
            self.counters.reclaim_commits = self.counters.reclaim_commits.saturating_add(1);
            self.counters.reclaim_entries_committed = self
                .counters
                .reclaim_entries_committed
                .saturating_add(u64::from(reply.committed_count));
        } else {
            self.counters.reclaim_aborts = self.counters.reclaim_aborts.saturating_add(1);
        }
        Ok(reply)
    }

    /// A live-swap batch built from the canonical reader and writer.
    pub fn canonical_batch(&self, nonce: u64) -> (TreclaimBatchHdr, Vec<ReclaimSwapEntry>) {
        let shared_gen = self.fossil.reclaim_generation(SHARED_QID);
        let writer_gen = self.fossil.reclaim_generation(WRITER_QID);
        let entries = vec![
            ReclaimSwapEntry {
                fgrp_fd: 0,
                volatility: VolatilityClass::Leased,
                requested_lease_mode: ReclaimLeaseMode::SharedRead as u8,
                handle: SHARED_HANDLE,
                expected_lease_gen: shared_gen,
            },
            ReclaimSwapEntry {
                fgrp_fd: 1,
                volatility: VolatilityClass::Leased,
                requested_lease_mode: ReclaimLeaseMode::ExclusiveWrite as u8,
                handle: WRITER_HANDLE,
                expected_lease_gen: writer_gen,
            },
        ];
        let mut batch = TreclaimBatchHdr {
            flags: port::migration_wire::RECLAIM_FLAG_LIVE_SWAP,
            entry_count: entries.len() as u16,
            batch_nonce: nonce,
            src_node_id: NODE_ID_A,
            dst_node_id: NODE_ID_B,
            handoff_proof: [0u8; 32],
        };
        batch.handoff_proof = batch.compute_handoff_proof(&HANDOFF_KEY);
        (batch, entries)
    }

    pub fn metrics(&self) -> ClusterMetrics {
        ClusterMetrics {
            ram_mb: self.counters.ram_bytes_sent / (1024 * 1024),
            venti_skipped_mb: self.counters.venti_skipped_bytes / (1024 * 1024),
            metadata_bytes: self.counters.metadata_bytes_sent,
            tlease_revokes: self.counters.tlease_revoke_frames,
            lease_generation_delta: self.counters.lease_generation_delta,
            rollback_scrubs: self.counters.rollback_scrubs,
            reclaim_commits: self.counters.reclaim_commits,
            reclaim_aborts: self.counters.reclaim_aborts,
        }
    }
}

impl Default for Cluster {
    fn default() -> Self {
        Self::new()
    }
}

/// The `migd` target with `fossil01`'s real `Treclaim` engine spliced into
/// Phase 4.  Everything else is the deterministic `SimTarget` staging surface.
pub struct ClusterTarget<'a> {
    pub inner: SimTarget,
    pub reclaim: &'a mut MemoryReclaimStore,
    pub counters: &'a mut WireCounters,
}

impl MigTarget for ClusterTarget<'_> {
    fn arch(&self) -> port::migration_wire::MigArch {
        self.inner.arch()
    }

    fn free_ram_mb(&self) -> u64 {
        self.inner.free_ram_mb()
    }

    fn node_id(&self) -> [u8; 16] {
        NODE_ID_B
    }

    fn alloc_session(&mut self) -> u32 {
        self.inner.alloc_session()
    }

    fn begin_session(&mut self, sid: u32, req: &BeginRequest) -> Result<(), MigError> {
        self.inner.begin_session(sid, req)
    }

    fn install_key(&mut self, sid: u32, generation: u32, key: [u8; 32]) -> Result<(), MigError> {
        self.inner.install_key(sid, generation, key)
    }

    fn stage_page(&mut self, sid: u32, seal: PageSeal<'_>) -> Result<(), MigError> {
        self.counters.ram_bytes_sent =
            self.counters.ram_bytes_sent.saturating_add(seal.plaintext.len() as u64);
        self.counters.ram_pages_sent = self.counters.ram_pages_sent.saturating_add(1);
        self.inner.stage_page(sid, seal)
    }

    fn materialize_retiring_generation(
        &mut self,
        sid: u32,
        generation: u32,
    ) -> Result<usize, MigError> {
        self.inner.materialize_retiring_generation(sid, generation)
    }

    fn install_snapshot(&mut self, sid: u32, snapshot: &ProcSnapshot) -> Result<(), MigError> {
        self.counters.metadata_bytes_sent = self
            .counters
            .metadata_bytes_sent
            .saturating_add(snapshot_bytes(snapshot) as u64);
        self.inner.install_snapshot(sid, snapshot)
    }

    fn reclaim(
        &mut self,
        sid: u32,
        batch: &TreclaimBatchHdr,
        entries: &[ReclaimSwapEntry],
        key: &[u8; 32],
    ) -> Result<RreclaimBatchHdr, MigError> {
        let mut raw = vec![0u8; TreclaimBatchHdr::LEN + entries.len() * ReclaimSwapEntry::LEN];
        batch.encode(&mut raw[..TreclaimBatchHdr::LEN])?;
        for (index, entry) in entries.iter().enumerate() {
            let offset = TreclaimBatchHdr::LEN + index * ReclaimSwapEntry::LEN;
            entry.encode(&mut raw[offset..offset + ReclaimSwapEntry::LEN])?;
        }
        let session = self.inner.sessions.get_mut(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))?;
        let reply_raw = process_live_swap_batch(&raw, key, self.reclaim);
        let reply = RreclaimBatchHdr::decode(&reply_raw)?;
        session.reclaim_status = reply.status;
        if reply.status == RECLAIM_STATUS_COMMITTED {
            session.last_proof = Some(batch.handoff_proof);
            session.committed_entries = session.committed_entries.checked_add(reply.committed_count)
                .ok_or_else(|| MigError::Target("too many committed reclaim entries".into()))?;
        } else {
            session.last_proof = None;
            session.committed_entries = 0;
        }
        self.counters.reclaim_attempts = self.counters.reclaim_attempts.saturating_add(1);
        if reply.status == RECLAIM_STATUS_COMMITTED {
            self.counters.reclaim_commits = self.counters.reclaim_commits.saturating_add(1);
            self.counters.reclaim_entries_committed = self
                .counters
                .reclaim_entries_committed
                .saturating_add(u64::from(reply.committed_count));
            self.counters.handoff_proofs_verified =
                self.counters.handoff_proofs_verified.saturating_add(1);
        } else {
            self.counters.reclaim_aborts = self.counters.reclaim_aborts.saturating_add(1);
        }
        Ok(reply)
    }

    fn commit(&mut self, sid: u32) -> Result<u32, MigError> {
        self.inner.commit(sid)
    }

    fn abort(&mut self, sid: u32, reason: &str) -> Result<(), MigError> {
        let live_before = self.inner.session_status(sid).map_or(0, |status| status.live_frames);
        self.inner.abort(sid, reason)?;
        let live_after = self.inner.session_status(sid).map_or(0, |status| status.live_frames);
        self.counters.rollback_scrubs = self
            .counters
            .rollback_scrubs
            .saturating_add(live_before.saturating_sub(live_after));
        Ok(())
    }

    fn session_status(&self, sid: u32) -> Option<SessionStatus> {
        self.inner.session_status(sid)
    }

    fn fault_decrypt(
        &mut self,
        sid: u32,
        vpage: u64,
    ) -> Result<Option<[u8; migd::pager_stage::PAGE_SIZE]>, MigError> {
        self.inner.fault_decrypt(sid, vpage)
    }
}

fn snapshot_bytes(snapshot: &ProcSnapshot) -> usize {
    let mut total = port::migration_wire::ProcSnapHeader::LEN;
    for thread in &snapshot.threads {
        total += 16 + pad8(thread.ureg.len()) + pad8(thread.fpu.len());
    }
    total + snapshot.fds.len() * SnapFdRecord::LEN + snapshot.ns_blob.len() + snapshot.identity.len()
}

const fn pad8(n: usize) -> usize {
    (8 - (n & 7)) & 7
}

/// The per-node view of a slaved bucket, used by the runbook tables.
pub fn arch_slug(arch: port::migration_wire::MigArch) -> &'static str {
    match arch {
        port::migration_wire::MigArch::X86_64 => "x86_64",
        port::migration_wire::MigArch::Aarch64 => "aarch64",
    }
}

/// Group the counters the runbook reports per scenario.
pub fn counter_table(counters: &WireCounters) -> BTreeMap<&'static str, String> {
    let mut out = BTreeMap::new();
    out.insert("ram_bytes_sent", counters.ram_bytes_sent.to_string());
    out.insert("venti_skipped_bytes", counters.venti_skipped_bytes.to_string());
    out.insert("tlease_revoke_frames", counters.tlease_revoke_frames.to_string());
    out.insert("lease_generation_delta", counters.lease_generation_delta.to_string());
    out.insert("rollback_scrubs", counters.rollback_scrubs.to_string());
    out.insert("reclaim_commits", counters.reclaim_commits.to_string());
    out.insert("reclaim_aborts", counters.reclaim_aborts.to_string());
    out
}

/// Unused re-exports kept explicit for downstream fixtures.
pub use port::lease::LeaseState;
pub use port::reclaim_batch::FidSnapshot as ReclaimFidSnapshot;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn venti01_deduplicates_identical_blocks() {
        let mut venti = Venti01::new();
        let first = venti.put(b"identical immutable weight bytes");
        let second = venti.put(b"identical immutable weight bytes");
        assert_eq!(first.0, second.0);
        assert_eq!(venti.blocks_put, 1);
        assert_eq!(venti.bytes_put, 32);
        assert_eq!(venti.get(&first), b"identical immutable weight bytes");
    }

    #[test]
    fn forbidden_signals_fail_the_zero_counter_gate() {
        let mut counters = WireCounters::default();
        assert!(counters.zero_forbidden());
        counters.tlease_revoke_frames = 1;
        assert!(!counters.zero_forbidden());
        counters.tlease_revoke_frames = 0;
        counters.lease_generation_delta = 1;
        assert!(!counters.zero_forbidden());
        counters.lease_generation_delta = 0;
        counters.venti_reopen_rpcs = 1;
        assert!(!counters.zero_forbidden());
        counters.venti_reopen_rpcs = 0;
        counters.fid_mutations_on_abort = 1;
        assert!(!counters.zero_forbidden());
    }

    #[test]
    fn the_cluster_binds_cpu01_to_cpu02_and_shared_servers() {
        let cluster = Cluster::new();
        assert_eq!(cluster.a.name, CPU01);
        assert_eq!(cluster.b.name, CPU02);
        assert_eq!(cluster.a.node_id, NODE_ID_A);
        assert_eq!(cluster.b.node_id, NODE_ID_B);
        assert_ne!(cluster.a.node_id, cluster.b.node_id);
        assert_eq!(arch_slug(port::migration_wire::MigArch::X86_64), "x86_64");
        let table = counter_table(&cluster.counters);
        assert_eq!(table["tlease_revoke_frames"], "0");
    }
}
