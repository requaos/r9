//! The `/proc/<pid>` source used by the process migration tests.
//!
//! [`SimProcess`] owns the deterministic multi-threaded `RFMEM` image and its
//! mutation schedule.  This adapter keeps that behaviour but builds every
//! `R9DIRTY1` and `R9PSNAP\0` streams (with the mandatory `R9LOGIN\0`
//! identity block) through the real `port::proc_mig`
//! encoders, then hands `migd` the decoded wire records.

#![forbid(unsafe_code)]

use migd::engine::{
    DirtyHarvest, MigError, MigSource, ProcSnapshot, SourceStats, ThreadUreg,
};
use migd::sim::SimProcess;
use port::migration_wire::{MigArch, SnapFdRecord};
use port::proc_mig::NsMountEntry;

use crate::proc_wire::{canonical_mounts, canonical_threads, round_trip_dirty, round_trip_snapshot};

/// A simulated process whose migration streams always travel through the
/// canonical `port::proc_mig` codecs.
pub struct ProcMigrationSource {
    pub sim: SimProcess,
    pub threads: Vec<(u32, Vec<u8>, Vec<u8>)>,
    pub ns_mounts: Vec<NsMountEntry>,
}

impl ProcMigrationSource {
    /// A two-thread `RFMEM` process with a Venti-backed text segment.
    pub fn new(pid: u32, arch: MigArch, heap_pages: u64) -> Self {
        Self {
            sim: SimProcess::new(pid, arch, heap_pages),
            threads: canonical_threads(),
            ns_mounts: canonical_mounts(),
        }
    }

    /// Replace the open-descriptor table (the snapshot encoder ships these
    /// records verbatim).
    pub fn with_fds(mut self, fds: Vec<SnapFdRecord>) -> Self {
        self.sim.fds = fds;
        self
    }

    /// The immutable text segment's byte count, which Venti elides.
    pub fn venti_text_bytes(&self) -> u64 {
        self.sim
            .segments
            .iter()
            .filter(|segment| segment.seg_flags & port::migration_wire::SEG_FLAG_VENTI_BACKED != 0)
            .map(|segment| segment.page_count * 4096)
            .sum()
    }
}

impl MigSource for ProcMigrationSource {
    fn pid(&self) -> u32 {
        self.sim.pid()
    }

    fn arch(&self) -> MigArch {
        self.sim.arch()
    }

    fn sec_flags(&self) -> u32 {
        self.sim.sec_flags()
    }

    fn mm_epoch(&self) -> u64 {
        self.sim.mm_epoch()
    }

    fn node_id(&self) -> [u8; 16] {
        self.sim.node_id()
    }

    fn ram_pages(&self) -> u64 {
        self.sim.ram_pages()
    }

    fn segments(&self) -> &[port::migration_wire::DirtySegmentDesc] {
        self.sim.segments()
    }

    fn dirty_log_enabled(&self) -> bool {
        self.sim.dirty_log_enabled()
    }

    fn frozen(&self) -> bool {
        self.sim.frozen()
    }

    fn enable_dirty_log(&mut self) -> Result<(), MigError> {
        self.sim.enable_dirty_log()
    }

    fn harvest_dirty(&mut self, round: u16, frozen_final: bool) -> Result<DirtyHarvest, MigError> {
        let harvest = self.sim.harvest_dirty(round, frozen_final)?;
        let decoded = round_trip_dirty(
            &self.sim,
            u32::from(round),
            frozen_final,
            &harvest.dirty_vpages,
        )
        .map_err(MigError::Source)?;
        Ok(DirtyHarvest {
            header: decoded.header,
            segments: decoded.segments,
            dirty_vpages: decoded.dirty_vpages,
        })
    }

    fn read_page(&self, vpage: u64) -> Result<[u8; migd::pager_stage::PAGE_SIZE], MigError> {
        self.sim.read_page(vpage)
    }

    fn venti_score_valid(
        &self,
        segment: &port::migration_wire::DirtySegmentDesc,
    ) -> Result<bool, MigError> {
        self.sim.venti_score_valid(segment)
    }

    fn freeze(&mut self) -> Result<(), MigError> {
        self.sim.freeze()
    }

    fn thaw(&mut self) -> Result<(), MigError> {
        self.sim.thaw()
    }

    fn snapshot(&mut self) -> Result<ProcSnapshot, MigError> {
        let snapshot = self.sim.snapshot()?;
        let decoded = round_trip_snapshot(
            &snapshot.identity,
            snapshot.header.arch,
            snapshot.header.pid,
            snapshot.header.proc_sec_flags,
            &self.threads,
            &snapshot.fds,
            &self.ns_mounts,
        )
        .map_err(MigError::Source)?;
        let threads = decoded
            .threads
            .iter()
            .map(|thread| ThreadUreg {
                tid: thread.slot,
                ureg: thread.regs.clone(),
                fpu: thread.stack.clone(),
            })
            .collect();
        Ok(ProcSnapshot {
            header: decoded.header,
            threads,
            fds: decoded.fds,
            ns_blob: decoded.ns_blob,
            gpu: snapshot.gpu,
            vm: snapshot.vm,
            identity: decoded.identity,
        })
    }

    fn lane_key(&self, generation: u32) -> Result<[u8; 32], MigError> {
        self.sim.lane_key(generation)
    }

    fn advance_lane_generation(&mut self) -> Result<u32, MigError> {
        self.sim.advance_lane_generation()
    }

    fn commit_and_reap(&mut self) -> Result<(), MigError> {
        self.sim.commit_and_reap()
    }

    fn source_stats(&self) -> SourceStats {
        self.sim.source_stats()
    }
}
