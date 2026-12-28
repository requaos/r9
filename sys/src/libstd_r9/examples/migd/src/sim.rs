//! The deterministic simulated source process and target node used by the host
//! tests, the 9P tree, and `migd --serve`.
//!
//! The source is a multi-threaded `RFMEM | RFSTACK` process with a Venti-backed
//! text segment, a writable heap, a stack, and open stateful/stateless
//! descriptors.  Threads re-dirty their hot pages on the rounds a test names,
//! which is what makes overwrite coalescing observable.

use std::collections::{BTreeMap, BTreeSet};

use crypto::identity::login::{ParsedLogin, SessionId};
use crypto::identity::{
    BundledCertificate, CertificateFields, CertificateRef, Domain, IssuerId, KeyId,
    ParsedCredential, Serial, Subject, Uid,
};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::mac::blake3_hash;
use ds::idset64::IdSet64;
use port::migration_wire::{
    DIRTY_FLAG_FROZEN_FINAL, DirtyDomain, DirtyMapHeader, DirtySegmentDesc, GpuStateHeader,
    MigArch, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, ProcSnapHeader, RECLAIM_STATUS_COMMITTED,
    ReclaimSwapEntry, RreclaimBatchHdr, SEG_FLAG_EXEC, SEG_FLAG_READ, SEG_FLAG_VENTI_BACKED,
    SEG_FLAG_WRITE, SnapFdPayload, SnapFdRecord, StatefulHandle, StatelessCap, TreclaimBatchHdr,
    VolatilityClass,
};
use port::proc_mig::{NsMountEntry, ProcSnapThread};

use crate::engine::{
    BeginRequest, DirtyHarvest, GpuPayload, MigError, MigSource, MigTarget, ProcSnapshot,
    SessionState, SessionStatus, SourceStats, ThreadUreg, VmPayload,
};
use crate::pager_stage::{
    MAX_PAGES_PER_PACKET, MockAeadPager, PAGE_SIZE, PageSeal, SealedPageStager,
};

pub const ORDWR: u8 = 2;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SimThread {
    pub tid: u32,
    pub pages: Vec<u64>,
}

/// The simulated source process.
pub struct SimProcess {
    pub pid: u32,
    pub arch: MigArch,
    pub sec_flags: u32,
    pub mm_epoch: u64,
    pub node_id: [u8; 16],
    pub segments: Vec<DirtySegmentDesc>,
    pub ram: BTreeMap<u64, [u8; PAGE_SIZE]>,
    pub dirty: BTreeSet<u64>,
    pub dirty_log: bool,
    pub frozen: bool,
    pub reaped: bool,
    pub threads: Vec<SimThread>,
    pub fds: Vec<SnapFdRecord>,
    pub ns_blob: Vec<u8>,
    pub gpu: Option<GpuPayload>,
    pub vm: Option<VmPayload>,
    pub mutate_rounds: BTreeSet<u16>,
    pub hot_pages: Vec<u64>,
    pub identity: Vec<u8>,
    pub freeze_count: u64,
    pub thaw_count: u64,
    pub revokes: u64,
    pub generation: u32,
    venti_blobs: BTreeMap<[u8; 32], Vec<u8>>,
}

fn sim_login_block(pid: u32) -> Vec<u8> {
    let domain = Domain([0xab; 16]);
    let uid = Uid::new(9007199254740993).unwrap();
    let fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: IssuerId::new([4; 16]).unwrap(),
            serial: Serial::new(4294967298).unwrap(),
        },
        subject: Subject::User(uid),
        issuer_kid: KeyId::new(1).unwrap(),
        valid_from: 1,
        expires: 12,
        static_x25519_pub: [11; 32],
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[55; 32]),
    };
    let groups = IdSet64::from_sorted_unique(&[0, 63, 64, 4294967297]).unwrap();
    let leaf = BundledCertificate::sign(fields, &groups, &[33; 32]).unwrap();
    let credential = ParsedCredential::new(leaf, None).unwrap();
    let mut sid = [0x5a; 16];
    sid[12..16].copy_from_slice(&pid.to_le_bytes());
    ParsedLogin::encode(&credential, SessionId(sid), domain, &groups).unwrap()
}

impl SimProcess {
    /// A process with `heap_pages` writable heap pages, a four-page Venti-backed
    /// text segment, an eight-page stack, two threads and two open fds.
    pub fn new(pid: u32, arch: MigArch, heap_pages: u64) -> Self {
        let text_pages = 4u64;
        let heap_base = 16u64;
        let stack_base = heap_base + heap_pages.max(1) + 8;
        let stack_pages = 8u64;
        let total = stack_base + stack_pages;

        let mut ram = BTreeMap::new();
        for vpage in 0..total {
            let mut page = [0u8; PAGE_SIZE];
            for (i, byte) in page.iter_mut().enumerate() {
                *byte = ((vpage.wrapping_mul(31).wrapping_add(pid as u64).wrapping_add(i as u64))
                    & 0xff) as u8;
            }
            ram.insert(vpage, page);
        }

        let text_bytes: Vec<u8> = (0..text_pages).flat_map(|v| ram[&v].iter().copied()).collect();
        let text_score = blake3_hash(&text_bytes);
        let mut venti_blobs = BTreeMap::new();
        venti_blobs.insert(text_score, text_bytes);

        let segments = vec![
            DirtySegmentDesc {
                base_page: 0,
                page_count: text_pages,
                seg_flags: SEG_FLAG_READ | SEG_FLAG_EXEC | SEG_FLAG_VENTI_BACKED,
                volatility: VolatilityClass::Immutable,
                backing_score: text_score,
            },
            DirtySegmentDesc {
                base_page: heap_base,
                page_count: heap_pages.max(1),
                seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE,
                volatility: VolatilityClass::Leased,
                backing_score: [0u8; 32],
            },
            DirtySegmentDesc {
                base_page: stack_base,
                page_count: stack_pages,
                seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE,
                volatility: VolatilityClass::Volatile,
                backing_score: [0u8; 32],
            },
        ];

        let hot_pages: Vec<u64> = (0..16).map(|i| heap_base + i).collect();
        let threads = vec![
            SimThread { tid: 1, pages: hot_pages[0..8].to_vec() },
            SimThread { tid: 2, pages: hot_pages[8..16].to_vec() },
        ];

        let handle = StatefulHandle { slot_idx: 9, r#gen: 3, shard_id: 1, flags: 0, epoch: 7 };
        let cap = StatelessCap {
            qid_path: 0x51,
            qid_vers: 1,
            qid_type: 0,
            mode: ORDWR,
            epoch: 7,
            authority_id: 0xabc,
            mac_tag: [0x42; 16],
        };
        let fds = vec![
            SnapFdRecord {
                fd: 0,
                open_mode: ORDWR,
                mount_slot: 0,
                offset: 4096,
                payload: SnapFdPayload::Stateful {
                    handle,
                    lease_generation: 11,
                    volatility: VolatilityClass::Leased,
                    chan_untrusted_wire: false,
                },
            },
            SnapFdRecord {
                fd: 1,
                open_mode: ORDWR,
                mount_slot: 1,
                offset: 0,
                payload: SnapFdPayload::Stateless { cap },
            },
            SnapFdRecord {
                fd: 2,
                open_mode: ORDWR,
                mount_slot: 0,
                offset: 0,
                payload: SnapFdPayload::LocalSynthetic { dev_letter: b'c', sub_kind: 0 },
            },
        ];

        let dirty: BTreeSet<u64> = ram.keys().copied().collect();
        let mut ns_blob = Vec::new();
        for (mount_slot, (spec, point)) in
            [(b"/srv/a".as_slice(), b"/a".as_slice()), (b"/srv/b", b"/b")].into_iter().enumerate()
        {
            NsMountEntry {
                mount_slot: mount_slot as u32,
                flags: 0,
                spec: spec.to_vec(),
                mount_point: point.to_vec(),
            }
            .encode(&mut ns_blob)
            .expect("sim mount entry");
        }


        Self {
            pid,
            arch,
            sec_flags: 0,
            mm_epoch: 7,
            node_id: [1u8; 16],
            segments,
            ram,
            dirty,
            dirty_log: false,
            frozen: false,
            reaped: false,
            threads,
            fds,
            ns_blob,
            gpu: None,
            vm: None,
            mutate_rounds: BTreeSet::new(),
            hot_pages,
            identity: sim_login_block(pid),
            freeze_count: 0,
            thaw_count: 0,
            revokes: 0,
            generation: 0,
            venti_blobs,
        }
    }

    pub fn text_page_count(&self) -> u64 {
        4
    }

    pub fn set_mutation_rounds(&mut self, rounds: impl IntoIterator<Item = u16>) {
        self.mutate_rounds = rounds.into_iter().collect();
    }

    pub fn clear_identity(&mut self) {
        self.identity.clear();
    }

    pub fn install_gpu(&mut self) {
        self.gpu = Some(GpuPayload {
            header: GpuStateHeader {
                ctx_id: 3,
                capset_id: port::migration_wire::VIRTIO_GPU_CAPSET_VENUS,
                virtio_feature_mask: 0xf,
                next_fence_id: 9,
                resource_count: 0,
                replay_shm_seg_idx: 0,
            },
            resources: Vec::new(),
            replay: Vec::new(),
        });
    }

    pub fn install_vm(&mut self) {
        self.vm = Some(VmPayload {
            header: port::migration_wire::VmStateHeader {
                arch: self.arch,
                vcpu_count: 1,
                irqchip_kind: match self.arch {
                    MigArch::X86_64 => port::migration_wire::IRQCHIP_X86_LAPIC_IOAPIC,
                    MigArch::Aarch64 => port::migration_wire::IRQCHIP_AARCH64_VGICV3,
                },
                guest_ram_pages: 1,
                tsc_or_cntvoff: 1,
                vcpu_blob_bytes: 0,
                irqchip_blob_bytes: 0,
            },
            vcpu_blob: Vec::new(),
            irqchip_blob: Vec::new(),
        });
    }

    fn mutate(&mut self, round: u16) {
        for thread in &self.threads {
            for (i, &vpage) in thread.pages.iter().enumerate() {
                if let Some(page) = self.ram.get_mut(&vpage) {
                    for (j, byte) in page.iter_mut().enumerate() {
                        *byte = (round as u8)
                            .wrapping_mul(17)
                            .wrapping_add(thread.tid as u8)
                            .wrapping_add(i as u8)
                            .wrapping_add((j % 251) as u8);
                    }
                    self.dirty.insert(vpage);
                }
            }
        }
    }

    fn header(&self, round: u16, frozen_final: bool, dirty_pages: u64) -> DirtyMapHeader {
        DirtyMapHeader {
            arch: self.arch,
            domain: DirtyDomain::ProcessMm,
            flags: if frozen_final { DIRTY_FLAG_FROZEN_FINAL } else { 0 },
            generation: round as u32,
            dirty_page_count: dirty_pages,
            roaring_byte_len: (dirty_pages as u32).saturating_mul(8),
            proc_sec_flags: self.sec_flags,
            mm_epoch: self.mm_epoch,
            segment_count: self.segments.len() as u16,
            container_count: 0,
        }
    }
}

impl MigSource for SimProcess {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn arch(&self) -> MigArch {
        self.arch
    }

    fn sec_flags(&self) -> u32 {
        self.sec_flags
    }

    fn mm_epoch(&self) -> u64 {
        self.mm_epoch
    }

    fn node_id(&self) -> [u8; 16] {
        self.node_id
    }

    fn ram_pages(&self) -> u64 {
        self.ram.len() as u64
    }

    fn segments(&self) -> &[DirtySegmentDesc] {
        &self.segments
    }

    fn dirty_log_enabled(&self) -> bool {
        self.dirty_log
    }

    fn frozen(&self) -> bool {
        self.frozen
    }

    fn enable_dirty_log(&mut self) -> Result<(), MigError> {
        self.dirty_log = true;
        Ok(())
    }

    fn harvest_dirty(&mut self, round: u16, frozen_final: bool) -> Result<DirtyHarvest, MigError> {
        if !self.dirty_log {
            return Err(MigError::Source("dirty log is not enabled".into()));
        }
        if frozen_final != self.frozen {
            return Err(MigError::Source(
                "final dirty harvest must follow freeze and only then".into(),
            ));
        }
        if !frozen_final && self.mutate_rounds.contains(&round) {
            self.mutate(round);
        }
        let dirty_vpages: Vec<u64> = self.dirty.iter().copied().collect();
        self.dirty.clear();
        let header = self.header(round, frozen_final, dirty_vpages.len() as u64);
        let mut bytes = [0u8; DirtyMapHeader::LEN];
        header.encode(&mut bytes)?;
        let header = DirtyMapHeader::decode(&bytes)?;
        Ok(DirtyHarvest { header, segments: self.segments.clone(), dirty_vpages })
    }

    fn read_page(&self, vpage: u64) -> Result<[u8; PAGE_SIZE], MigError> {
        self.ram
            .get(&vpage)
            .copied()
            .ok_or_else(|| MigError::Source(format!("no RAM page {vpage}")))
    }

    fn venti_score_valid(&self, segment: &DirtySegmentDesc) -> Result<bool, MigError> {
        Ok(self
            .venti_blobs
            .get(&segment.backing_score)
            .is_some_and(|blob| blake3_hash(blob) == segment.backing_score))
    }

    fn freeze(&mut self) -> Result<(), MigError> {
        if self.frozen {
            return Err(MigError::Source("process is already frozen".into()));
        }
        self.frozen = true;
        self.freeze_count += 1;
        Ok(())
    }

    fn thaw(&mut self) -> Result<(), MigError> {
        self.frozen = false;
        self.thaw_count += 1;
        Ok(())
    }

    fn snapshot(&mut self) -> Result<ProcSnapshot, MigError> {
        if !self.frozen {
            return Err(MigError::Source("snapshot requires a frozen process".into()));
        }
        if self.identity.is_empty() {
            return Err(MigError::Source("proc_mig: snapshot requires a login identity".into()));
        }
        let ureg_bytes: u32 = self
            .threads
            .iter()
            .map(|t| {
                ProcSnapThread { slot: t.tid, regs: vec![t.tid as u8; 64], stack: vec![0u8; 512] }
                    .wire_len() as u32
            })
            .sum();
        let header = ProcSnapHeader {
            arch: self.arch,
            proc_sec_flags: self.sec_flags,
            pid: self.pid,
            thread_count: self.threads.len() as u16,
            fd_count: self.fds.len() as u32,
            ns_mount_count: 2,
            ureg_blob_bytes: ureg_bytes,
            ns_blob_bytes: self.ns_blob.len() as u32,
        };
        let mut bytes = [0u8; ProcSnapHeader::LEN];
        header.encode(&mut bytes)?;
        let header = ProcSnapHeader::decode(&bytes)?;
        let threads = self
            .threads
            .iter()
            .map(|t| ThreadUreg { tid: t.tid, ureg: vec![t.tid as u8; 64], fpu: vec![0u8; 512] })
            .collect();
        Ok(ProcSnapshot {
            header,
            threads,
            fds: self.fds.clone(),
            ns_blob: self.ns_blob.clone(),
            gpu: self.gpu.clone(),
            vm: self.vm.clone(),
            identity: self.identity.clone(),
        })
    }

    fn lane_key(&self, generation: u32) -> Result<[u8; 32], MigError> {
        Ok([(generation as u8).wrapping_add(1); 32])
    }

    fn advance_lane_generation(&mut self) -> Result<u32, MigError> {
        self.generation = self.generation.saturating_add(1);
        Ok(self.generation)
    }

    fn commit_and_reap(&mut self) -> Result<(), MigError> {
        if !self.frozen {
            return Err(MigError::Source("source husk is not frozen".into()));
        }
        self.reaped = true;
        self.frozen = false;
        Ok(())
    }

    fn source_stats(&self) -> SourceStats {
        SourceStats {
            revokes: self.revokes,
            freezes: self.freeze_count,
            thaws: self.thaw_count,
            lane_generation: self.generation,
        }
    }
}

pub struct SimSession {
    pub req: Option<BeginRequest>,
    pub state: SessionState,
    pub pager: MockAeadPager,
    pub snapshot: Option<ProcSnapshot>,
    pub rounds: u32,
    pub target_pid: u32,
    pub abort_reason: Option<String>,
    pub bytes_staged: u64,
    pub reclaim_status: u16,
    pub committed_entries: u16,
    pub last_proof: Option<[u8; 32]>,
    pub scrubbed_on_abort: u64,
    pub key_generation: u32,
}

impl Default for SimSession {
    fn default() -> Self {
        Self {
            req: None,
            state: SessionState::Staging,
            pager: MockAeadPager::new(),
            snapshot: None,
            rounds: 0,
            target_pid: 0,
            abort_reason: None,
            bytes_staged: 0,
            reclaim_status: port::migration_wire::RECLAIM_STATUS_ABORTED_VALIDATION,
            committed_entries: 0,
            last_proof: None,
            scrubbed_on_abort: 0,
            key_generation: 0,
        }
    }
}

/// The simulated target node (`NodeId_B`).
pub struct SimTarget {
    pub arch: MigArch,
    pub free_ram_mb: u64,
    pub node_id: [u8; 16],
    pub next_sid: u32,
    pub next_pid: u32,
    pub sessions: BTreeMap<u32, SimSession>,
    /// Test injection: force this `Rreclaim` status at Phase 4.
    pub reclaim_override: Option<u16>,
    /// Test injection: the node certificate serial is on `revoked.roar`.
    pub crl_revoked: bool,
    /// Test injection: refuse the snapshot install.
    pub reject_snapshot: bool,
}

impl SimTarget {
    pub fn new(arch: MigArch, free_ram_mb: u64) -> Self {
        Self {
            arch,
            free_ram_mb,
            node_id: [2u8; 16],
            next_sid: 1,
            next_pid: 1000,
            sessions: BTreeMap::new(),
            reclaim_override: None,
            crl_revoked: false,
            reject_snapshot: false,
        }
    }

    pub fn session(&self, sid: u32) -> Option<&SimSession> {
        self.sessions.get(&sid)
    }
}

impl MigTarget for SimTarget {
    fn arch(&self) -> MigArch {
        self.arch
    }

    fn free_ram_mb(&self) -> u64 {
        self.free_ram_mb
    }

    fn node_id(&self) -> [u8; 16] {
        self.node_id
    }

    fn alloc_session(&mut self) -> u32 {
        let sid = self.next_sid;
        self.next_sid = self.next_sid.saturating_add(1);
        self.sessions.insert(sid, SimSession::default());
        sid
    }

    fn begin_session(&mut self, sid: u32, req: &BeginRequest) -> Result<(), MigError> {
        if req.sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP) != 0 {
            return Err(MigError::NonMigratablePrivateProcess { proc_sec_flags: req.sec_flags });
        }
        if req.arch != self.arch {
            return Err(MigError::ArchMismatch { source: req.arch, target: self.arch });
        }
        let need_mb = req.ram_pages.saturating_mul(PAGE_SIZE as u64).div_ceil(1024 * 1024);
        if self.free_ram_mb < need_mb {
            return Err(MigError::InsufficientTargetRam { need_mb, have_mb: self.free_ram_mb });
        }
        let session = self
            .sessions
            .get_mut(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))?;
        session.req = Some(*req);
        session.state = SessionState::Staging;
        session.abort_reason = None;
        Ok(())
    }

    fn install_key(&mut self, sid: u32, generation: u32, key: [u8; 32]) -> Result<(), MigError> {
        let session = self
            .sessions
            .get_mut(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))?;
        session.pager.install_key(generation, key)?;
        session.key_generation = generation;
        Ok(())
    }

    fn stage_page(&mut self, sid: u32, seal: PageSeal<'_>) -> Result<(), MigError> {
        let session = self
            .sessions
            .get_mut(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))?;
        if session.state != SessionState::Staging && session.state != SessionState::Cutover {
            return Err(MigError::Target(format!("session {sid} is {}", session.state.as_str())));
        }
        session.pager.stage_page(seal)?;
        session.bytes_staged = session.bytes_staged.saturating_add(PAGE_SIZE as u64);
        session.rounds = session.rounds.max(seal.round as u32);
        Ok(())
    }

    fn materialize_retiring_generation(
        &mut self,
        sid: u32,
        generation: u32,
    ) -> Result<usize, MigError> {
        let session = self
            .sessions
            .get_mut(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))?;
        Ok(session.pager.materialize_retiring_generation(generation)?)
    }

    fn install_snapshot(&mut self, sid: u32, snapshot: &ProcSnapshot) -> Result<(), MigError> {
        if self.reject_snapshot {
            return Err(MigError::Target("snapshot install refused by injection".into()));
        }
        crate::engine::encode_snapshot_raw(snapshot).map_err(MigError::Target)?;
        if snapshot.header.arch != self.arch {
            return Err(MigError::ArchMismatch { source: snapshot.header.arch, target: self.arch });
        }
        if snapshot.header.proc_sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP) != 0 {
            return Err(MigError::NonMigratablePrivateProcess {
                proc_sec_flags: snapshot.header.proc_sec_flags,
            });
        }
        if snapshot.header.thread_count as usize != snapshot.threads.len()
            || snapshot.header.fd_count as usize != snapshot.fds.len()
        {
            return Err(MigError::Target("snapshot table counts do not match".into()));
        }
        let session = self
            .sessions
            .get_mut(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))?;
        session.snapshot = Some(snapshot.clone());
        session.state = SessionState::Cutover;
        session.reclaim_status = port::migration_wire::RECLAIM_STATUS_ABORTED_VALIDATION;
        session.committed_entries = 0;
        session.last_proof = None;
        Ok(())
    }

    fn reclaim(
        &mut self,
        sid: u32,
        batch: &TreclaimBatchHdr,
        entries: &[ReclaimSwapEntry],
        key: &[u8; 32],
    ) -> Result<RreclaimBatchHdr, MigError> {
        batch.validate()?;
        if usize::from(batch.entry_count) != entries.len() {
            return Err(MigError::Target("Treclaim entry_count mismatch".into()));
        }
        if batch.dst_node_id != self.node_id {
            return Err(MigError::Target("Treclaim addressed to another node".into()));
        }
        if batch.verify_handoff_proof(key).is_err() {
            return Err(MigError::HandoffProofMismatch);
        }
        let forced = self.reclaim_override.or(if self.crl_revoked {
            Some(port::migration_wire::RECLAIM_STATUS_ABORTED_CRL)
        } else {
            None
        });
        let session = self
            .sessions
            .get_mut(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))?;
        let status = match forced {
            Some(status) => status,
            None => {
                let valid = entries.iter().all(|entry| {
                    session.snapshot.as_ref().is_some_and(|snapshot| {
                        snapshot.fds.iter().any(|record| {
                            record.fd == entry.fgrp_fd
                                && matches!(
                                    record.payload,
                                    SnapFdPayload::Stateful { handle, .. } if handle == entry.handle
                                )
                        })
                    })
                });
                if valid {
                    RECLAIM_STATUS_COMMITTED
                } else {
                    port::migration_wire::RECLAIM_STATUS_ABORTED_VALIDATION
                }
            }
        };
        session.reclaim_status = status;
        let batch_committed = if status == RECLAIM_STATUS_COMMITTED { entries.len() as u16 } else { 0 };
        if status == RECLAIM_STATUS_COMMITTED {
            session.committed_entries = session.committed_entries.saturating_add(batch_committed);
        } else {
            session.committed_entries = 0;
        }
        session.last_proof = Some(batch.handoff_proof);
        let reply = RreclaimBatchHdr {
            status,
            committed_count: batch_committed,
            first_failed_idx: 0,
            server_epoch: 1,
            batch_nonce: batch.batch_nonce,
        };
        let mut bytes = [0u8; RreclaimBatchHdr::LEN];
        reply.encode(&mut bytes)?;
        Ok(RreclaimBatchHdr::decode(&bytes)?)
    }

    fn commit(&mut self, sid: u32) -> Result<u32, MigError> {
        let session = self
            .sessions
            .get_mut(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))?;
        let snapshot = session
            .snapshot
            .as_ref()
            .ok_or_else(|| MigError::Target("commit without a snapshot".into()))?;
        let stateful_count = snapshot
            .fds
            .iter()
            .filter(|record| matches!(record.payload, SnapFdPayload::Stateful { .. }))
            .count();
        if stateful_count > 0
            && (session.last_proof.is_none()
                || session.reclaim_status != RECLAIM_STATUS_COMMITTED
                || usize::from(session.committed_entries) < stateful_count)
        {
            return Err(MigError::Target("commit without a committed Treclaim(LIVE_SWAP)".into()));
        }
        if session.state != SessionState::Cutover {
            return Err(MigError::Target(format!("commit from {} state", session.state.as_str())));
        }
        let pid = self.next_pid;
        self.next_pid = self.next_pid.saturating_add(1);
        session.target_pid = pid;
        session.state = SessionState::Committed;
        Ok(pid)
    }

    fn abort(&mut self, sid: u32, reason: &str) -> Result<(), MigError> {
        let session = self
            .sessions
            .get_mut(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))?;
        let drained = session.pager.abort_and_drain_all();
        session.scrubbed_on_abort = session.scrubbed_on_abort.saturating_add(drained.len() as u64);
        session.state = SessionState::Aborted;
        session.abort_reason = Some(reason.to_string());
        session.target_pid = 0;
        Ok(())
    }

    fn session_status(&self, sid: u32) -> Option<SessionStatus> {
        let session = self.sessions.get(&sid)?;
        Some(SessionStatus {
            sid,
            state: session.state,
            rounds: session.rounds,
            staged_pages: session.pager.staged_count(),
            overwritten_pages: session.pager.overwritten_count(),
            bytes_staged: session.bytes_staged,
            decrypts: session.pager.decrypt_count(),
            scrubs: session.pager.scrub_count(),
            live_frames: session.pager.live_frames() as u64,
            target_pid: session.target_pid,
        })
    }

    fn fault_decrypt(&mut self, sid: u32, vpage: u64) -> Result<Option<[u8; PAGE_SIZE]>, MigError> {
        let session = self
            .sessions
            .get_mut(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))?;
        Ok(session.pager.fault_decrypt(vpage)?)
    }
}

/// The number of pages one packet can carry, for callers that build batches.
pub const fn max_packet_pages() -> u16 {
    MAX_PAGES_PER_PACKET
}

/// A local-synthetic fd record used by the 9P snapshot path.
pub fn local_fd(fd: u32) -> SnapFdRecord {
    SnapFdRecord {
        fd,
        open_mode: ORDWR,
        mount_slot: 0,
        offset: 0,
        payload: SnapFdPayload::LocalSynthetic { dev_letter: b'c', sub_kind: 0 },
    }
}
