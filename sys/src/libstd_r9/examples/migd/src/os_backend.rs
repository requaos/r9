//! Live process and remote-node backends for `migd`.
//!
//! [`OsSource`] drives `/proc/<pid>` directly, [`OsTarget`] installs into a
//! `/proc/migclone` container and [`RemoteTarget`] drives a peer `migd
//! --serve` over 9P2000 with `r9_9p::client::Client`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};

use crypto::mac::blake3_hash;
use port::migration_wire::{
    DirtyMapHeader, DirtySegmentDesc, MAX_DIRTY_SEGMENTS, MAX_ROARING_STREAM_BYTES,
    MAX_SNAP_BYTES, MigArch, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE,
    RECLAIM_FLAG_LIVE_SWAP, RECLAIM_STATUS_ABORTED_VALIDATION, RECLAIM_STATUS_COMMITTED,
    ReclaimSwapEntry, RoaringContainerHdr, RoaringContainerKind, RreclaimBatchHdr,
    SEG_FLAG_VENTI_BACKED, SnapFdPayload, TreclaimBatchHdr,
};
use port::proc_mig::MigSegmentsLayout;
use r9_9p::client::Client;
use r9_9p::{ORDWR, OREAD, OWRITE};

use crate::domstate::{
    CertifiedExportSnapshot, MigratedLeaseState, MigratedQuotaState, MigratedReplayState,
    MigratedStreamState,
};
use crate::engine::{
    BeginRequest, DirtyHarvest, MigError, MigSource, MigTarget, ProcSnapshot, SessionState,
    SessionStatus, SourceStats, decode_snapshot_raw, encode_snapshot_raw,
};
use crate::pager_stage::{PAGE_SIZE, PageSeal};

/// A `Twrite` carrying `MAX_SNAP_BYTES` plus the 9P header, one 1 MiB message.
pub const MSIZE: u32 = MAX_SNAP_BYTES + 24;

/// Authenticated-session node identity seam for production backends.  The
/// live daemon supplies `R9_NODE_ID` from the authenticated node credential;
/// the host fallback derives a nonconstant identity from local host facts.
pub fn runtime_node_id() -> [u8; 16] {
    if let Ok(text) = std::env::var("R9_NODE_ID") {
        let bytes = text.trim().as_bytes();
        if bytes.len() == 32 {
            let mut out = [0u8; 16];
            let mut ok = true;
            for i in 0..16 {
                let hi = (bytes[2 * i] as char).to_digit(16);
                let lo = (bytes[2 * i + 1] as char).to_digit(16);
                match (hi, lo) {
                    (Some(hi), Some(lo)) => out[i] = ((hi << 4) | lo) as u8,
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok && out != [0u8; 16] {
                return out;
            }
        }
    }
    let mut h = crypto::mac::Blake3::new();
    h.update(b"r9 migd node identity\0");
    for path in [
        "/etc/hostname",
        "#c/hostname",
        "#c/sysname",
        "#c/principal",
        "#c/user",
        "#l/ether0/addr",
        "/net/ether0/addr",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            h.update(&bytes);
        }
    }
    if let Ok(user) = std::env::var("USER") {
        h.update(user.as_bytes());
    }
    if let Ok(host) = std::env::var("HOSTNAME") {
        h.update(host.as_bytes());
    }
    let digest = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    if out == [0u8; 16] {
        out[0] = 1;
    }
    out
}
const MAX_DIRTY_STREAM: usize =
    DirtyMapHeader::LEN + MAX_DIRTY_SEGMENTS as usize * DirtySegmentDesc::LEN
        + MAX_ROARING_STREAM_BYTES as usize;
const MAX_SEGMENTS_WIRE: usize =
    MigSegmentsLayout::HDR_LEN + MAX_DIRTY_SEGMENTS as usize * DirtySegmentDesc::LEN;

pub fn local_arch() -> MigArch {
    if cfg!(target_arch = "aarch64") { MigArch::Aarch64 } else { MigArch::X86_64 }
}

fn io_err(path: &Path, error: impl std::fmt::Display) -> MigError {
    MigError::Source(format!("{}: {error}", path.display()))
}

fn target_io_err(path: &Path, error: impl std::fmt::Display) -> MigError {
    MigError::Target(format!("{}: {error}", path.display()))
}

fn read_file_once(path: &Path, max: usize) -> Result<Vec<u8>, std::io::Error> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; max];
    let n = file.read(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

fn write_ctl(proc_root: &Path, pid: u32, verb: &str) -> Result<(), MigError> {
    let path = proc_root.join(pid.to_string()).join("ctl");
    let mut opts = OpenOptions::new();
    opts.write(true);
    if !cfg!(target_os = "r9") {
        opts.append(true);
    }
    let mut file = opts.open(&path).map_err(|e| io_err(&path, e))?;
    file.write_all(verb.as_bytes()).map_err(|e| io_err(&path, e))?;
    Ok(())
}

fn page_offset(vpage: u64) -> Result<u64, MigError> {
    vpage.checked_mul(PAGE_SIZE as u64).ok_or_else(|| MigError::Source("vpage offset overflow".into()))
}

fn page_offset_i64(vpage: u64) -> Result<i64, MigError> {
    let off = page_offset(vpage)?;
    i64::try_from(off).map_err(|_| MigError::Source("vpage offset overflow".into()))
}

fn read_dirty_bytes(path: &Path) -> Result<Vec<u8>, MigError> {
    read_file_once(path, MAX_DIRTY_STREAM).map_err(|e| io_err(path, e))
}

/// Decode a canonical `R9DIRTY1` stream into its header, segments and dirty
/// virtual page indices.
pub fn decode_dirty(bytes: &[u8]) -> Result<DirtyHarvest, MigError> {
    if bytes.len() < DirtyMapHeader::LEN {
        return Err(MigError::Source("R9DIRTY1 stream is shorter than its header".into()));
    }
    let header = DirtyMapHeader::decode(&bytes[..DirtyMapHeader::LEN])
        .map_err(|e| MigError::Source(format!("R9DIRTY1: {e:?}")))?;
    let seg_end = DirtyMapHeader::LEN
        .checked_add(header.segment_count as usize * DirtySegmentDesc::LEN)
        .ok_or_else(|| MigError::Source("R9DIRTY1 segment table overflows".into()))?;
    if bytes.len() < seg_end {
        return Err(MigError::Source("R9DIRTY1 stream is shorter than its segment table".into()));
    }
    let mut segments = Vec::with_capacity(header.segment_count as usize);
    for index in 0..header.segment_count as usize {
        let at = DirtyMapHeader::LEN + index * DirtySegmentDesc::LEN;
        segments.push(
            DirtySegmentDesc::decode(&bytes[at..at + DirtySegmentDesc::LEN])
                .map_err(|e| MigError::Source(format!("R9DIRTY1: {e:?}")))?,
        );
    }
    let end = seg_end
        .checked_add(header.roaring_byte_len as usize)
        .ok_or_else(|| MigError::Source("R9DIRTY1 roaring length overflows".into()))?;
    if bytes.len() < end {
        return Err(MigError::Source("R9DIRTY1 stream is shorter than its roaring payload".into()));
    }
    if bytes.len() != end {
        return Err(MigError::Source("R9DIRTY1 stream has trailing bytes".into()));
    }
    let mut dirty_vpages = Vec::new();
    let mut at = seg_end;
    let mut previous_high = None;
    for _ in 0..header.container_count {
        if at + RoaringContainerHdr::LEN > end {
            return Err(MigError::Source("R9DIRTY1 container header is truncated".into()));
        }
        let container = RoaringContainerHdr::decode(&bytes[at..at + RoaringContainerHdr::LEN])
            .map_err(|e| MigError::Source(format!("R9DIRTY1: {e:?}")))?;
        if previous_high.is_some_and(|high| container.high_key <= high) {
            return Err(MigError::Source("R9DIRTY1 containers are not strictly ordered".into()));
        }
        previous_high = Some(container.high_key);
        at += RoaringContainerHdr::LEN;
        let payload_end = at
            .checked_add(container.payload_byte_len as usize)
            .ok_or_else(|| MigError::Source("R9DIRTY1 container payload overflows".into()))?;
        if payload_end > end {
            return Err(MigError::Source("R9DIRTY1 container payload is truncated".into()));
        }
        let payload = &bytes[at..payload_end];
        let high = u64::from(container.high_key) << 16;
        match container.kind {
            RoaringContainerKind::Array => {
                for low in payload.chunks_exact(2) {
                    dirty_vpages.push(high | u64::from(u16::from_le_bytes([low[0], low[1]])));
                }
            }
            RoaringContainerKind::Bitmap => {
                for (byte_index, byte) in payload.iter().enumerate() {
                    for bit in 0..8 {
                        if byte & (1 << bit) != 0 {
                            dirty_vpages.push(high | (byte_index * 8 + bit) as u64);
                        }
                    }
                }
            }
            RoaringContainerKind::Run => {
                for pair in payload.chunks_exact(4) {
                    let start = u16::from_le_bytes([pair[0], pair[1]]);
                    let len = u16::from_le_bytes([pair[2], pair[3]]);
                    let last = start as u32 + len as u32;
                    if last > u16::MAX as u32 {
                        return Err(MigError::Source("R9DIRTY1 run overflows a container".into()));
                    }
                    for low in start..=last as u16 {
                        dirty_vpages.push(high | u64::from(low));
                    }
                }
            }
        }
        let padded = (container.payload_byte_len as usize + 7) & !7;
        at = at
            .checked_add(padded)
            .ok_or_else(|| MigError::Source("R9DIRTY1 container padding overflows".into()))?;
    }
    if at != end {
        return Err(MigError::Source("R9DIRTY1 roaring stream length is not canonical".into()));
    }
    dirty_vpages.sort_unstable();
    if dirty_vpages.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(MigError::Source("R9DIRTY1 roaring payload has duplicate pages".into()));
    }
    if dirty_vpages.len() as u64 != header.dirty_page_count {
        return Err(MigError::Source(
            "R9DIRTY1 page count disagrees with its Roaring payload".into(),
        ));
    }
    Ok(DirtyHarvest { header, segments, dirty_vpages })
}

pub struct OsSource {
    proc_root: PathBuf,
    pid: u32,
    arch: MigArch,
    sec_flags: u32,
    mm_epoch: u64,
    node_id: [u8; 16],
    ram_pages: u64,
    segments: Vec<DirtySegmentDesc>,
    segments_wire: Vec<u8>,
    dirty_log: bool,
    frozen: bool,
    reaped: bool,
    generation: u32,
    freezes: u64,
    thaws: u64,
    raw_snapshot: Option<Vec<u8>>,
    certified: Option<CertifiedExportSnapshot>,
    certified_required: bool,
    certified_issue: Option<String>,
}

impl OsSource {
    pub fn open(pid: u32) -> Result<Self, MigError> {
        Self::open_in(Path::new("/proc"), pid)
    }

    pub fn open_in(proc_root: impl AsRef<Path>, pid: u32) -> Result<Self, MigError> {
        let proc_root = proc_root.as_ref().to_path_buf();
        let dir = proc_root.join(pid.to_string());
        let segments_path = dir.join("segments");
        let segments_bytes = read_file_once(&segments_path, MAX_SEGMENTS_WIRE)
            .map_err(|e| io_err(&segments_path, e))?;
        let layout = MigSegmentsLayout::decode(&segments_bytes)
            .map_err(|e| MigError::Source(format!("segments: {e}")))?;
        let dirty_path = dir.join("dirty");
        let dirty_bytes = read_dirty_bytes(&dirty_path)?;
        let raw_sec_flags = if dirty_bytes.len() >= DirtyMapHeader::LEN {
            u32::from_le_bytes(dirty_bytes[32..36].try_into().unwrap())
        } else {
            0
        };
        let harvest = decode_dirty(&dirty_bytes).map_err(|e| {
            if harvest_private(dirty_bytes.as_slice()) {
                MigError::NonMigratablePrivateProcess { proc_sec_flags: raw_sec_flags }
            } else {
                e
            }
        })?;
        let ram_pages = layout.segments.iter().fold(0u64, |acc, seg| acc.saturating_add(seg.page_count));
        Ok(Self {
            proc_root,
            pid,
            arch: harvest.header.arch,
            sec_flags: harvest.header.proc_sec_flags,
            mm_epoch: harvest.header.mm_epoch,
            node_id: runtime_node_id(),
            ram_pages,
            segments: layout.segments,
            segments_wire: segments_bytes,
            dirty_log: false,
            frozen: false,
            reaped: false,
            generation: 0,
            freezes: 0,
            thaws: 0,
            raw_snapshot: None,
            certified: None,
            certified_required: false,
            certified_issue: None,
        })
    }

    /// Bind the authenticated source node identity from the serving-node
    /// credential/config before any certified operation.  No environment or
    /// host-fact fallback is accepted on this path.
    pub fn set_certified_node_id(&mut self, node_id: [u8; 16]) -> Result<(), MigError> {
        if node_id == [0u8; 16] {
            return Err(MigError::Source("certified source node identity is zero".into()));
        }
        self.node_id = node_id;
        Ok(())
    }

    /// Attach the authenticated export/session snapshot collected for this
    /// certified migration.  A production certified source must call this (or
    /// `open_certified`) so empty/default state can never certify a manifest.
    pub fn attach_certified_state(&mut self, snapshot: CertifiedExportSnapshot) -> Result<(), MigError> {
        snapshot.validate().map_err(|e| MigError::Source(e.into()))?;
        self.certified = Some(snapshot);
        self.certified_required = true;
        self.certified_issue = None;
        Ok(())
    }

    /// Require an authenticated production snapshot; without one the certified
    /// migration is refused rather than silently using trait defaults.
    pub fn require_certified_state(&mut self) {
        self.certified_required = true;
        if self.certified.is_none() {
            self.certified_issue = Some("missing authenticated export snapshot".into());
        }
    }

    fn dir(&self) -> PathBuf {
        self.proc_root.join(self.pid.to_string())
    }

    fn read_dirty_now(&self) -> Result<DirtyHarvest, MigError> {
        let path = self.dir().join("dirty");
        let bytes = read_dirty_bytes(&path)?;
        decode_dirty(&bytes)
    }
}

fn harvest_private(bytes: &[u8]) -> bool {
    bytes.len() >= DirtyMapHeader::LEN
        && u32::from_le_bytes(bytes[32..36].try_into().unwrap()) & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP)
            != 0
}

impl MigSource for OsSource {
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
        self.ram_pages
    }

    fn segments(&self) -> &[DirtySegmentDesc] {
        &self.segments
    }

    fn segments_wire(&self) -> Result<Vec<u8>, MigError> {
        Ok(self.segments_wire.clone())
    }

    fn dirty_log_enabled(&self) -> bool {
        self.dirty_log
    }

    fn frozen(&self) -> bool {
        self.frozen
    }

    fn enable_dirty_log(&mut self) -> Result<(), MigError> {
        write_ctl(&self.proc_root, self.pid, "dirtylog on")?;
        self.dirty_log = true;
        Ok(())
    }

    fn harvest_dirty(&mut self, _round: u16, frozen_final: bool) -> Result<DirtyHarvest, MigError> {
        if !self.dirty_log {
            return Err(MigError::Source("dirty log is not enabled".into()));
        }
        if frozen_final != self.frozen {
            return Err(MigError::Source(
                "final dirty harvest must follow freeze and only then".into(),
            ));
        }
        let harvest = self.read_dirty_now()?;
        self.mm_epoch = harvest.header.mm_epoch;
        self.sec_flags = harvest.header.proc_sec_flags;
        Ok(harvest)
    }

    fn read_page(&self, vpage: u64) -> Result<[u8; PAGE_SIZE], MigError> {
        let path = self.dir().join("mem");
        let offset = page_offset_i64(vpage)?;
        let mut file = File::open(&path).map_err(|e| io_err(&path, e))?;
        file.seek(SeekFrom::Start(offset as u64)).map_err(|e| io_err(&path, e))?;
        let mut page = [0u8; PAGE_SIZE];
        file.read_exact(&mut page).map_err(|e| io_err(&path, e))?;
        Ok(page)
    }

    fn venti_score_valid(&self, segment: &DirtySegmentDesc) -> Result<bool, MigError> {
        if segment.seg_flags & SEG_FLAG_VENTI_BACKED == 0 {
            return Ok(true);
        }
        let end = segment
            .base_page
            .checked_add(segment.page_count)
            .ok_or_else(|| MigError::Source("segment range overflow".into()))?;
        let mut bytes = Vec::with_capacity(segment.page_count as usize * PAGE_SIZE);
        for vpage in segment.base_page..end {
            bytes.extend_from_slice(&self.read_page(vpage)?);
        }
        Ok(blake3_hash(&bytes) == segment.backing_score)
    }

    fn freeze(&mut self) -> Result<(), MigError> {
        if self.frozen {
            return Err(MigError::Source("process is already frozen".into()));
        }
        write_ctl(&self.proc_root, self.pid, "freeze")?;
        self.frozen = true;
        self.freezes += 1;
        Ok(())
    }

    fn thaw(&mut self) -> Result<(), MigError> {
        write_ctl(&self.proc_root, self.pid, "dirtylog off")?;
        write_ctl(&self.proc_root, self.pid, "thaw")?;
        self.dirty_log = false;
        self.frozen = false;
        self.thaws += 1;
        Ok(())
    }

    fn snapshot(&mut self) -> Result<ProcSnapshot, MigError> {
        if !self.frozen {
            return Err(MigError::Source("snapshot requires a frozen process".into()));
        }
        let path = self.dir().join("snap");
        let bytes = read_file_once(&path, MAX_SNAP_BYTES as usize).map_err(|e| io_err(&path, e))?;
        let snapshot = decode_snapshot_raw(&bytes).map_err(MigError::Source)?;
        self.raw_snapshot = Some(bytes);
        Ok(snapshot)
    }

    fn snapshot_raw(&mut self) -> Result<Option<Vec<u8>>, MigError> {
        Ok(self.raw_snapshot.clone())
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
        write_ctl(&self.proc_root, self.pid, "reap")?;
        self.frozen = false;
        self.dirty_log = false;
        self.reaped = true;
        Ok(())
    }

    fn source_stats(&self) -> SourceStats {
        SourceStats { revokes: 0, freezes: self.freezes, thaws: self.thaws, lane_generation: self.generation }
    }

    fn migration_streams(&self) -> Vec<MigratedStreamState> {
        self.certified.as_ref().map(|s| s.streams.clone()).unwrap_or_default()
    }

    fn migration_leases(&self, _snapshot: &ProcSnapshot) -> Vec<MigratedLeaseState> {
        self.certified.as_ref().map(|s| s.leases.clone()).unwrap_or_default()
    }

    fn migration_quota(&self) -> MigratedQuotaState {
        self.certified.as_ref().map(|s| s.quota.clone()).unwrap_or_default()
    }

    fn migration_replay(&self) -> MigratedReplayState {
        self.certified.as_ref().map(|s| s.replay.clone()).unwrap_or_default()
    }

    fn certified_state_required(&self) -> bool {
        self.certified_required
    }

    fn certified_state_issue(&self) -> Option<String> {
        self.certified_issue.clone().or_else(|| {
            if self.certified_required && self.certified.is_none() {
                Some("missing authenticated export snapshot".into())
            } else {
                None
            }
        })
    }

    fn apply_migration_state(
        &self,
        manifest: &mut crate::domstate::MigratedSessionState,
    ) -> Result<(), MigError> {
        if let Some(snapshot) = &self.certified {
            manifest.bind_authoritative_export(
                snapshot.export_manifest_digest,
                snapshot.required_bytes,
                snapshot.required_ops,
                snapshot.required_fids,
                snapshot.required_streams,
                snapshot.deferred_tags.clone(),
            );
            manifest.adoption_blob = snapshot.adoption_blob.clone();
        }
        Ok(())
    }

    fn migration_entries(&self, snapshot: &ProcSnapshot) -> Result<Vec<ReclaimSwapEntry>, MigError> {
        if let Some(certified) = &self.certified {
            let mut fids: Vec<&crate::domstate::MigratedFidState> =
                certified.fids.iter().filter(|fid| fid.stateful).collect();
            fids.sort_by_key(|fid| fid.fd);
            let mut entries = Vec::with_capacity(fids.len());
            for fid in fids {
                let handle = port::fid::StatefulHandle::from_wire(&fid.handle)
                    .map_err(|e| MigError::Source(format!("export fid handle: {e}")))?;
                let volatility = port::fid::VolatilityClass::from_byte(fid.volatility)
                    .map_err(|e| MigError::Source(format!("export fid volatility: {e}")))?;
                let requested_lease_mode = match volatility {
                    port::fid::VolatilityClass::Leased => {
                        if matches!(fid.open_mode & 0x03, 1 | 2) { 2 } else { 1 }
                    }
                    port::fid::VolatilityClass::Volatile => 0,
                    port::fid::VolatilityClass::Immutable => {
                        return Err(MigError::Source("immutable fid cannot migrate".into()));
                    }
                };
                entries.push(ReclaimSwapEntry {
                    fgrp_fd: fid.fd,
                    volatility,
                    requested_lease_mode,
                    handle,
                    expected_lease_gen: fid.lease_generation,
                });
            }
            return Ok(entries);
        }
        Ok(crate::engine::reclaim_entries(snapshot))
    }
}

struct OsSession {
    pid: u32,
    req: Option<BeginRequest>,
    state: SessionState,
    staged_vpages: BTreeSet<u64>,
    staged_pages: u64,
    overwritten_pages: u64,
    bytes_staged: u64,
    rounds: u32,
    snapshot: Option<ProcSnapshot>,
    snapshot_installed: bool,
    reclaim_status: u16,
    committed_entries: u16,
    last_proof: Option<[u8; 32]>,
    abort_reason: Option<String>,
    alloc_error: Option<MigError>,
}

impl OsSession {
    fn new(pid: u32, alloc_error: Option<MigError>) -> Self {
        Self {
            pid,
            req: None,
            state: SessionState::Staging,
            staged_vpages: BTreeSet::new(),
            staged_pages: 0,
            overwritten_pages: 0,
            bytes_staged: 0,
            rounds: 0,
            snapshot: None,
            snapshot_installed: false,
            reclaim_status: RECLAIM_STATUS_ABORTED_VALIDATION,
            committed_entries: 0,
            last_proof: None,
            abort_reason: None,
            alloc_error,
        }
    }
}

pub struct OsTarget {
    proc_root: PathBuf,
    arch: MigArch,
    free_ram_mb: u64,
    node_id: [u8; 16],
    next_sid: u32,
    sessions: BTreeMap<u32, OsSession>,
    certified_destination: Option<Box<dyn crate::certified::CertifiedDestination>>,
}

impl OsTarget {
    pub fn new(arch: MigArch, free_ram_mb: u64) -> Self {
        Self::with_proc_root(Path::new("/proc"), arch, free_ram_mb)
    }

    pub fn with_proc_root(proc_root: impl AsRef<Path>, arch: MigArch, free_ram_mb: u64) -> Self {
        Self {
            proc_root: proc_root.as_ref().to_path_buf(),
            arch,
            free_ram_mb,
            node_id: runtime_node_id(),
            next_sid: 1,
            sessions: BTreeMap::new(),
            certified_destination: None,
        }
    }

    pub fn set_certified_destination(
        &mut self,
        destination: Box<dyn crate::certified::CertifiedDestination>,
    ) {
        self.certified_destination = Some(destination);
    }

    fn session(&self, sid: u32) -> Result<&OsSession, MigError> {
        self.sessions
            .get(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))
    }

    fn session_mut(&mut self, sid: u32) -> Result<&mut OsSession, MigError> {
        self.sessions
            .get_mut(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))
    }

    fn pid_dir(&self, pid: u32) -> PathBuf {
        self.proc_root.join(pid.to_string())
    }
}

impl MigTarget for OsTarget {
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
        let path = self.proc_root.join("migclone");
        let parsed = (|| -> Result<u32, MigError> {
            let bytes = read_file_once(&path, 64).map_err(|e| io_err(&path, e))?;
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| MigError::Target("migclone: not UTF-8".into()))?;
            let pid: u32 = text
                .trim()
                .parse()
                .map_err(|_| MigError::Target(format!("migclone: bad pid {text:?}")))?;
            if pid == 0 {
                return Err(MigError::Target("migclone: zero pid".into()));
            }
            Ok(pid)
        })();
        match parsed {
            Ok(pid) => {
                self.sessions.insert(sid, OsSession::new(pid, None));
            }
            Err(err) => {
                self.sessions.insert(sid, OsSession::new(0, Some(err)));
            }
        }
        sid
    }

    fn begin_session(&mut self, sid: u32, req: &BeginRequest) -> Result<(), MigError> {
        let arch = self.arch;
        let session = self.session_mut(sid)?;
        if let Some(err) = session.alloc_error.take() {
            return Err(err);
        }
        if req.arch != arch {
            return Err(MigError::ArchMismatch { source: req.arch, target: arch });
        }
        if req.sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP) != 0 {
            return Err(MigError::NonMigratablePrivateProcess { proc_sec_flags: req.sec_flags });
        }
        if session.pid == 0 {
            return Err(MigError::Target("migclone: no target pid".into()));
        }
        session.req = Some(*req);
        session.state = SessionState::Staging;
        session.abort_reason = None;
        Ok(())
    }

    fn install_key(&mut self, sid: u32, generation: u32, key: [u8; 32]) -> Result<(), MigError> {
        let _ = self.session(sid)?;
        core::hint::black_box((generation, key));
        Ok(())
    }

    fn stage_page(&mut self, sid: u32, seal: PageSeal<'_>) -> Result<(), MigError> {
        let (pid, state) = {
            let session = self.session(sid)?;
            (session.pid, session.state)
        };
        if state != SessionState::Staging && state != SessionState::Cutover {
            return Err(MigError::Target(format!("session {sid} is {}", state.as_str())));
        }
        let path = self.pid_dir(pid).join("mem");
        let offset = page_offset(seal.vpage).map_err(|e| MigError::Target(e.to_string()))?;
        let mut file = OpenOptions::new().write(true).open(&path).map_err(|e| target_io_err(&path, e))?;
        file.seek(SeekFrom::Start(offset)).map_err(|e| target_io_err(&path, e))?;
        let n = file.write(seal.plaintext).map_err(|e| target_io_err(&path, e))?;
        if n != PAGE_SIZE {
            return Err(MigError::Target(format!("mem: short page write {n}")));
        }
        let session = self.session_mut(sid)?;
        if session.staged_vpages.insert(seal.vpage) {
            session.staged_pages = session.staged_pages.saturating_add(1);
        } else {
            session.overwritten_pages = session.overwritten_pages.saturating_add(1);
        }
        session.bytes_staged = session.bytes_staged.saturating_add(PAGE_SIZE as u64);
        session.rounds = session.rounds.max(seal.round as u32);
        Ok(())
    }

    fn materialize_retiring_generation(
        &mut self,
        sid: u32,
        _generation: u32,
    ) -> Result<usize, MigError> {
        let _ = self.session(sid)?;
        Ok(0)
    }

    fn install_segments(&mut self, sid: u32, bytes: &[u8]) -> Result<(), MigError> {
        MigSegmentsLayout::decode(bytes)
            .map_err(|e| MigError::Target(format!("segments: {e}")))?;
        let (pid, state) = {
            let session = self.session(sid)?;
            (session.pid, session.state)
        };
        if state != SessionState::Staging && state != SessionState::Cutover {
            return Err(MigError::Target(format!("session {sid} is {}", state.as_str())));
        }
        let path = self.pid_dir(pid).join("segments");
        let mut file = OpenOptions::new().write(true).open(&path).map_err(|e| target_io_err(&path, e))?;
        let n = file.write(bytes).map_err(|e| target_io_err(&path, e))?;
        if n != bytes.len() {
            return Err(MigError::Target(format!(
                "segments: short write {n} of {}",
                bytes.len()
            )));
        }
        Ok(())
    }

    fn install_snapshot(&mut self, sid: u32, snapshot: &ProcSnapshot) -> Result<(), MigError> {
        let raw = encode_snapshot_raw(snapshot).map_err(MigError::Target)?;
        self.install_snapshot_raw(sid, &raw)
    }

    fn install_snapshot_raw(&mut self, sid: u32, raw: &[u8]) -> Result<(), MigError> {
        if raw.len() > MAX_SNAP_BYTES as usize {
            return Err(MigError::Target(port::proc_mig::ESNAPTOOBIG.into()));
        }
        let parsed = decode_snapshot_raw(raw).map_err(MigError::Target)?;
        let (pid, state) = {
            let session = self.session(sid)?;
            (session.pid, session.state)
        };
        if state != SessionState::Staging && state != SessionState::Cutover {
            return Err(MigError::Target(format!("session {sid} is {}", state.as_str())));
        }
        let path = self.pid_dir(pid).join("snap");
        let mut file = OpenOptions::new().write(true).open(&path).map_err(|e| target_io_err(&path, e))?;
        let n = file.write(raw).map_err(|e| target_io_err(&path, e))?;
        if n != raw.len() {
            return Err(MigError::Target(format!("snap: short write {n} of {}", raw.len())));
        }
        let session = self.session_mut(sid)?;
        session.snapshot = Some(parsed);
        session.snapshot_installed = true;
        session.state = SessionState::Cutover;
        session.reclaim_status = RECLAIM_STATUS_ABORTED_VALIDATION;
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
        let session = self.session_mut(sid)?;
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
        let status = if valid { RECLAIM_STATUS_COMMITTED } else { RECLAIM_STATUS_ABORTED_VALIDATION };
        let committed_count = if status == RECLAIM_STATUS_COMMITTED { entries.len() as u16 } else { 0 };
        session.reclaim_status = status;
        if status == RECLAIM_STATUS_COMMITTED {
            session.committed_entries = session.committed_entries.saturating_add(committed_count);
        } else {
            session.committed_entries = 0;
        }
        session.last_proof = Some(batch.handoff_proof);
        Ok(RreclaimBatchHdr {
            status,
            committed_count,
            first_failed_idx: 0,
            server_epoch: 1,
            batch_nonce: batch.batch_nonce,
        })
    }

    fn validate_migration_state(
        &mut self,
        sid: u32,
        state: &crate::domstate::MigratedSessionState,
        results: &[port::migration_wire::ReclaimSwapResult],
    ) -> Result<(), MigError> {
        let Some(destination) = self.certified_destination.as_mut() else {
            return Err(MigError::Target(
                "certified destination export is not configured on this target".into(),
            ));
        };
        destination.validate(sid, state, results)
    }

    fn activate_migration_state(
        &mut self,
        sid: u32,
        state: &crate::domstate::MigratedSessionState,
    ) -> Result<(), MigError> {
        let Some(destination) = self.certified_destination.as_mut() else {
            return Err(MigError::Target(
                "certified destination export is not configured on this target".into(),
            ));
        };
        destination.activate(sid, state)
    }

    fn commit(&mut self, sid: u32) -> Result<u32, MigError> {
        let (pid, state, snapshot_installed) = {
            let session = self.session(sid)?;
            (session.pid, session.state, session.snapshot_installed)
        };
        if !snapshot_installed {
            return Err(MigError::Target("commit without a snapshot".into()));
        }
        if state != SessionState::Cutover {
            return Err(MigError::Target(format!("commit from {} state", state.as_str())));
        }
        let session = self.session(sid)?;
        let stateful_count = session
            .snapshot
            .as_ref()
            .map(|snapshot| {
                snapshot
                    .fds
                    .iter()
                    .filter(|record| matches!(record.payload, SnapFdPayload::Stateful { .. }))
                    .count()
            })
            .unwrap_or(0);
        if stateful_count > 0
            && (session.last_proof.is_none()
                || session.reclaim_status != RECLAIM_STATUS_COMMITTED
                || usize::from(session.committed_entries) < stateful_count)
        {
            return Err(MigError::Target("commit without a committed Treclaim(LIVE_SWAP)".into()));
        }
        write_ctl(&self.proc_root, pid, "commit").map_err(|e| MigError::Target(e.to_string()))?;
        let session = self.session_mut(sid)?;
        session.state = SessionState::Committed;
        Ok(pid)
    }

    fn abort(&mut self, sid: u32, reason: &str) -> Result<(), MigError> {
        let session = match self.sessions.get_mut(&sid) {
            Some(session) => session,
            None => return Ok(()),
        };
        if session.state == SessionState::Aborted {
            return Ok(());
        }
        session.state = SessionState::Aborted;
        session.abort_reason = Some(reason.to_string());
        let pid = session.pid;
        if pid == 0 {
            return Ok(());
        }
        write_ctl(&self.proc_root, pid, "reap").map_err(|e| MigError::Target(e.to_string()))
    }

    fn session_status(&self, sid: u32) -> Option<SessionStatus> {
        let session = self.sessions.get(&sid)?;
        Some(SessionStatus {
            sid,
            state: session.state,
            rounds: session.rounds,
            staged_pages: session.staged_pages,
            overwritten_pages: session.overwritten_pages,
            bytes_staged: session.bytes_staged,
            decrypts: 0,
            scrubs: 0,
            live_frames: 0,
            target_pid: if session.state == SessionState::Committed { session.pid } else { 0 },
        })
    }

    fn fault_decrypt(&mut self, sid: u32, vpage: u64) -> Result<Option<[u8; PAGE_SIZE]>, MigError> {
        let pid = self.session(sid)?.pid;
        let path = self.pid_dir(pid).join("mem");
        let offset = page_offset(vpage).map_err(|e| MigError::Target(e.to_string()))?;
        let Ok(mut file) = File::open(&path) else { return Ok(None) };
        if file.seek(SeekFrom::Start(offset)).is_err() {
            return Ok(None);
        }
        let mut page = [0u8; PAGE_SIZE];
        if file.read_exact(&mut page).is_err() {
            return Ok(None);
        }
        Ok(Some(page))
    }
}

struct SessionFids {
    ctl: u32,
    segments: u32,
    mem: u32,
    snap: u32,
    _status: u32,
}

struct RemoteSession {
    state: SessionState,
    rounds: u32,
    staged_vpages: BTreeSet<u64>,
    staged_pages: u64,
    overwritten_pages: u64,
    bytes_staged: u64,
    target_pid: u32,
    last_round: u16,
    fids: Option<SessionFids>,
    reclaim_status: u16,
    committed_entries: u16,
    last_proof: Option<[u8; 32]>,
    abort_reason: Option<String>,
}

impl RemoteSession {
    fn new() -> Self {
        Self {
            state: SessionState::Staging,
            rounds: 0,
            staged_vpages: BTreeSet::new(),
            staged_pages: 0,
            overwritten_pages: 0,
            bytes_staged: 0,
            target_pid: 0,
            last_round: 0,
            fids: None,
            reclaim_status: RECLAIM_STATUS_ABORTED_VALIDATION,
            committed_entries: 0,
            last_proof: None,
            abort_reason: None,
        }
    }
}

pub struct RemoteTarget {
    client: Client<TcpStream>,
    root_fid: u32,
    next_fid: u32,
    arch: MigArch,
    free_ram_mb: u64,
    node_id: [u8; 16],
    node_id_authenticated: bool,
    sessions: BTreeMap<u32, RemoteSession>,
    alloc_error: Option<MigError>,
}

fn client_err(error: r9_9p::client::Error) -> MigError {
    MigError::Target(error.to_string())
}

fn push_hex(out: &mut Vec<u8>, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize]);
        out.push(HEX[(byte & 0xf) as usize]);
    }
}

impl RemoteTarget {
    pub fn connect(addr: &str) -> Result<Self, MigError> {
        Self::connect_with(addr, local_arch(), u64::MAX)
    }

    pub fn connect_with(addr: &str, arch: MigArch, free_ram_mb: u64) -> Result<Self, MigError> {
        let stream = TcpStream::connect(addr)
            .map_err(|e| MigError::Target(format!("connect {addr}: {e}")))?;
        Self::from_stream(stream, arch, free_ram_mb)
    }

    /// Bind the exact authenticated destination NodeId.  A production
    /// certified target must use this seam instead of the plain-9P identity
    /// reply.
    pub fn with_node_id(mut self, node_id: [u8; 16]) -> Self {
        self.node_id = node_id;
        self.node_id_authenticated = true;
        self
    }

    /// Test wrapper hook for the certified ticketed migration authority.
    pub fn client_mut(&mut self) -> &mut Client<TcpStream> {
        &mut self.client
    }

    pub fn from_stream(
        stream: TcpStream,
        arch: MigArch,
        free_ram_mb: u64,
    ) -> Result<Self, MigError> {
        let mut client = Client::new(stream);
        let negotiated = client.version(MSIZE, "9P2000").map_err(client_err)?;
        if negotiated < MSIZE {
            return Err(MigError::Target(format!(
                "server negotiated msize {negotiated}, need {MSIZE} for one-write snapshots"
            )));
        }
        client.attach(0, "glenda", "/mnt/mig").map_err(client_err)?;
        Ok(Self {
            client,
            root_fid: 0,
            next_fid: 1,
            arch,
            free_ram_mb,
            node_id: runtime_node_id(),
            node_id_authenticated: false,
            sessions: BTreeMap::new(),
            alloc_error: None,
        })
    }

    fn alloc_fid(&mut self) -> u32 {
        let fid = self.next_fid;
        self.next_fid = self.next_fid.saturating_add(1);
        fid
    }

    fn open_session_file(&mut self, sid: u32, name: &str, mode: u8) -> Result<u32, MigError> {
        let sid_text = sid.to_string();
        let fid = self.alloc_fid();
        let qids = self
            .client
            .walk(self.root_fid, fid, &["sessions", sid_text.as_str(), name])
            .map_err(client_err)?;
        if qids.len() != 3 {
            let _ = self.client.clunk(fid);
            return Err(MigError::Target(format!("walk sessions/{sid}/{name} incomplete")));
        }
        self.client.open(fid, mode).map_err(client_err)?;
        Ok(fid)
    }

    fn open_new_session(&mut self) -> Result<u32, MigError> {
        let fid = self.alloc_fid();
        let qids = self.client.walk(self.root_fid, fid, &["sessions", "new"]).map_err(client_err)?;
        if qids.len() != 2 {
            let _ = self.client.clunk(fid);
            return Err(MigError::Target("walk sessions/new incomplete".into()));
        }
        self.client.open(fid, ORDWR).map_err(client_err)?;
        let data = self.client.read(fid, 0, 64).map_err(client_err)?;
        let _ = self.client.clunk(fid);
        let text = String::from_utf8(data).map_err(|_| MigError::Target("sessions/new: bad UTF-8".into()))?;
        let rest = text
            .trim()
            .strip_prefix("sid ")
            .ok_or_else(|| MigError::Target(format!("sessions/new: {text:?}")))?;
        rest.parse::<u32>().map_err(|_| MigError::Target(format!("sessions/new: {text:?}")))
    }

    fn ctl_write(&mut self, fid: u32, line: &[u8]) -> Result<(), MigError> {
        let n = self.client.write(fid, 0, line).map_err(client_err)?;
        if n as usize != line.len() {
            return Err(MigError::Target(format!("ctl: short write {n} of {}", line.len())));
        }
        Ok(())
    }

    fn read_ctl_reply(&mut self, fid: u32) -> Result<String, MigError> {
        let data = self.client.read(fid, 0, 256).map_err(client_err)?;
        String::from_utf8(data).map_err(|_| MigError::Target("ctl: reply is not UTF-8".into()))
    }

    fn session(&self, sid: u32) -> Result<&RemoteSession, MigError> {
        self.sessions
            .get(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))
    }

    fn session_mut(&mut self, sid: u32) -> Result<&mut RemoteSession, MigError> {
        self.sessions
            .get_mut(&sid)
            .ok_or_else(|| MigError::Target(format!("no target session {sid}")))
    }
}

impl MigTarget for RemoteTarget {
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
        self.alloc_error = None;
        match self.open_new_session() {
            Ok(sid) => {
                self.sessions.insert(sid, RemoteSession::new());
                sid
            }
            Err(err) => {
                self.alloc_error = Some(err);
                0
            }
        }
    }

    fn begin_session(&mut self, sid: u32, req: &BeginRequest) -> Result<(), MigError> {
        if let Some(err) = self.alloc_error.take() {
            return Err(err);
        }
        if req.arch != self.arch {
            return Err(MigError::ArchMismatch { source: req.arch, target: self.arch });
        }
        if req.sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP) != 0 {
            return Err(MigError::NonMigratablePrivateProcess { proc_sec_flags: req.sec_flags });
        }
        let ctl = self.open_session_file(sid, "ctl", ORDWR)?;
        let segments = self.open_session_file(sid, "segments", OWRITE)?;
        let mem = self.open_session_file(sid, "mem", OWRITE)?;
        let snap = self.open_session_file(sid, "snap", OWRITE)?;
        let status = self.open_session_file(sid, "status", OREAD)?;
        {
            let session = self.session_mut(sid)?;
            session.fids = Some(SessionFids { ctl, segments, mem, snap, _status: status });
            session.state = SessionState::Staging;
            session.abort_reason = None;
        }
        let arch = match req.arch {
            MigArch::X86_64 => "x86_64",
            MigArch::Aarch64 => "aarch64",
        };
        let line = format!(
            "begin arch={arch} pid={} sec_flags=0x{:x} mm_epoch={} ram_pages={}\n",
            req.pid, req.sec_flags, req.mm_epoch, req.ram_pages
        );
        self.ctl_write(ctl, line.as_bytes())?;
        // Learn the authenticated destination node's identity from the
        // destination daemon rather than assuming a shared hardcoded constant.
        if !self.node_id_authenticated {
            self.ctl_write(ctl, b"node-id\n")?;
            let reply = self.read_ctl_reply(ctl)?;
            if let Some(hex) = reply.trim().strip_prefix("node-id ") {
            let bytes = hex.as_bytes();
            if bytes.len() == 32 {
                let mut node_id = [0u8; 16];
                let mut ok = true;
                for i in 0..16 {
                    let hi = (bytes[2 * i] as char).to_digit(16);
                    let lo = (bytes[2 * i + 1] as char).to_digit(16);
                    match (hi, lo) {
                        (Some(hi), Some(lo)) => node_id[i] = ((hi << 4) | lo) as u8,
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok && node_id != [0u8; 16] {
                    self.node_id = node_id;
                }
            }
            }
        }
        let _ = status;
        Ok(())
    }

    fn install_key(&mut self, sid: u32, generation: u32, key: [u8; 32]) -> Result<(), MigError> {
        let ctl = self.session(sid)?.fids.as_ref().ok_or_else(|| MigError::Target("session not begun".into()))?.ctl;
        let mut line = format!("key gen={generation} key=").into_bytes();
        push_hex(&mut line, &key);
        line.push(b'\n');
        let result = self.ctl_write(ctl, &line);
        line.fill(0);
        result
    }

    fn stage_page(&mut self, sid: u32, seal: PageSeal<'_>) -> Result<(), MigError> {
        let (state, fids, last_round) = {
            let session = self.session(sid)?;
            (session.state, session.fids.as_ref().ok_or_else(|| MigError::Target("session not begun".into()))?, session.last_round)
        };
        if state != SessionState::Staging && state != SessionState::Cutover {
            return Err(MigError::Target(format!("session {sid} is {}", state.as_str())));
        }
        let ctl = fids.ctl;
        let mem = fids.mem;
        if seal.round != last_round {
            let line = format!("round {}\n", seal.round);
            self.ctl_write(ctl, line.as_bytes())?;
            self.session_mut(sid)?.last_round = seal.round;
        }
        let offset = page_offset_i64(seal.vpage)?;
        let n = self.client.write(mem, offset, seal.plaintext).map_err(client_err)?;
        if n as usize != PAGE_SIZE {
            return Err(MigError::Target(format!("mem: short page write {n}")));
        }
        let session = self.session_mut(sid)?;
        if session.staged_vpages.insert(seal.vpage) {
            session.staged_pages = session.staged_pages.saturating_add(1);
        } else {
            session.overwritten_pages = session.overwritten_pages.saturating_add(1);
        }
        session.bytes_staged = session.bytes_staged.saturating_add(PAGE_SIZE as u64);
        session.rounds = session.rounds.max(seal.round as u32);
        Ok(())
    }

    fn materialize_retiring_generation(
        &mut self,
        sid: u32,
        _generation: u32,
    ) -> Result<usize, MigError> {
        let _ = self.session(sid)?;
        Ok(0)
    }

    fn install_segments(&mut self, sid: u32, bytes: &[u8]) -> Result<(), MigError> {
        MigSegmentsLayout::decode(bytes)
            .map_err(|e| MigError::Target(format!("segments: {e}")))?;
        let fid = self.session(sid)?.fids.as_ref().ok_or_else(|| MigError::Target("session not begun".into()))?.segments;
        let n = self.client.write(fid, 0, bytes).map_err(client_err)?;
        if n as usize != bytes.len() {
            return Err(MigError::Target(format!("segments: short write {n} of {}", bytes.len())));
        }
        Ok(())
    }

    fn install_snapshot(&mut self, sid: u32, snapshot: &ProcSnapshot) -> Result<(), MigError> {
        let raw = encode_snapshot_raw(snapshot).map_err(MigError::Target)?;
        self.install_snapshot_raw(sid, &raw)
    }

    fn install_snapshot_raw(&mut self, sid: u32, raw: &[u8]) -> Result<(), MigError> {
        if raw.len() > MAX_SNAP_BYTES as usize {
            return Err(MigError::Target(port::proc_mig::ESNAPTOOBIG.into()));
        }
        let state = self.session(sid)?.state;
        if state != SessionState::Staging && state != SessionState::Cutover {
            return Err(MigError::Target(format!("session {sid} is {}", state.as_str())));
        }
        let fid = self.session(sid)?.fids.as_ref().ok_or_else(|| MigError::Target("session not begun".into()))?.snap;
        let n = self.client.write(fid, 0, raw).map_err(client_err)?;
        if n as usize != raw.len() {
            return Err(MigError::Target(format!("snap: short write {n} of {}", raw.len())));
        }
        let session = self.session_mut(sid)?;
        session.state = SessionState::Cutover;
        session.reclaim_status = RECLAIM_STATUS_ABORTED_VALIDATION;
        session.committed_entries = 0;
        session.last_proof = None;
        Ok(())
    }

    fn reclaim(
        &mut self,
        sid: u32,
        batch: &TreclaimBatchHdr,
        entries: &[ReclaimSwapEntry],
        _key: &[u8; 32],
    ) -> Result<RreclaimBatchHdr, MigError> {
        batch.validate()?;
        if usize::from(batch.entry_count) != entries.len() {
            return Err(MigError::Target("Treclaim entry_count mismatch".into()));
        }
        let ctl = self.session(sid)?.fids.as_ref().ok_or_else(|| MigError::Target("session not begun".into()))?.ctl;
        let mut line = b"reclaim server=".to_vec();
        push_hex(&mut line, &batch.src_node_id);
        line.extend_from_slice(format!(" nonce={} proof=", batch.batch_nonce).as_bytes());
        push_hex(&mut line, &batch.handoff_proof);
        line.push(b'\n');
        self.ctl_write(ctl, &line)?;
        let reply = self.read_ctl_reply(ctl)?;
        let line = reply.trim();
        let (status, committed_count) = if let Some(rest) = line.strip_prefix("committed ") {
            let count = rest.parse::<u16>().map_err(|_| MigError::Target(format!("reclaim: {line:?}")))?;
            (RECLAIM_STATUS_COMMITTED, count)
        } else if let Some(rest) = line.strip_prefix("aborted ") {
            let status = rest.parse::<u16>().map_err(|_| MigError::Target(format!("reclaim: {line:?}")))?;
            (status, 0)
        } else {
            return Err(MigError::Target(format!("reclaim: {line:?}")));
        };
        let session = self.session_mut(sid)?;
        session.reclaim_status = status;
        if status == RECLAIM_STATUS_COMMITTED {
            session.committed_entries = session.committed_entries.saturating_add(committed_count);
        } else {
            session.committed_entries = 0;
        }
        session.last_proof = Some(batch.handoff_proof);
        Ok(RreclaimBatchHdr {
            status,
            committed_count,
            first_failed_idx: 0,
            server_epoch: 1,
            batch_nonce: batch.batch_nonce,
        })
    }

    fn validate_migration_state(
        &mut self,
        sid: u32,
        state: &crate::domstate::MigratedSessionState,
        _results: &[port::migration_wire::ReclaimSwapResult],
    ) -> Result<(), MigError> {
        let ctl = self.session(sid)?.fids.as_ref().ok_or_else(|| MigError::Target("session not begun".into()))?.ctl;
        let mut line = b"migrate-validate ".to_vec();
        push_hex(&mut line, &state.encode());
        line.push(b'\n');
        self.ctl_write(ctl, &line)?;
        let reply = self.read_ctl_reply(ctl)?;
        if reply.trim() != "validated" {
            return Err(MigError::Target(format!("destination validation refused: {}", reply.trim())));
        }
        Ok(())
    }

    fn activate_migration_state(
        &mut self,
        sid: u32,
        state: &crate::domstate::MigratedSessionState,
    ) -> Result<(), MigError> {
        let ctl = self.session(sid)?.fids.as_ref().ok_or_else(|| MigError::Target("session not begun".into()))?.ctl;
        let mut line = b"migrate-activate ".to_vec();
        push_hex(&mut line, &state.encode());
        line.push(b'\n');
        self.ctl_write(ctl, &line)?;
        let reply = self.read_ctl_reply(ctl)?;
        if reply.trim() != "activated" {
            return Err(MigError::Target(format!("destination activation refused: {}", reply.trim())));
        }
        Ok(())
    }

    fn commit(&mut self, sid: u32) -> Result<u32, MigError> {
        let state = self.session(sid)?.state;
        if state != SessionState::Cutover {
            return Err(MigError::Target(format!("commit from {} state", state.as_str())));
        }
        let ctl = self.session(sid)?.fids.as_ref().ok_or_else(|| MigError::Target("session not begun".into()))?.ctl;
        self.ctl_write(ctl, b"commit\n")?;
        let reply = self.read_ctl_reply(ctl)?;
        let line = reply.trim();
        let rest = line
            .strip_prefix("committed ")
            .ok_or_else(|| MigError::Target(format!("commit: {line:?}")))?;
        let pid = rest.parse::<u32>().map_err(|_| MigError::Target(format!("commit: {line:?}")))?;
        let session = self.session_mut(sid)?;
        session.state = SessionState::Committed;
        session.target_pid = pid;
        Ok(pid)
    }

    fn abort(&mut self, sid: u32, reason: &str) -> Result<(), MigError> {
        let (state, ctl) = match self.sessions.get_mut(&sid) {
            Some(session) => {
                if session.state == SessionState::Aborted {
                    return Ok(());
                }
                session.state = SessionState::Aborted;
                session.abort_reason = Some(reason.to_string());
                (session.state, session.fids.as_ref().map(|fids| fids.ctl))
            }
            None => return Ok(()),
        };
        let _ = state;
        let Some(ctl) = ctl else { return Ok(()) };
        let cleaned: String = reason
            .chars()
            .map(|c| if c.is_whitespace() || c.is_control() { ' ' } else { c })
            .collect();
        let line = format!("abort {cleaned}\n");
        self.ctl_write(ctl, line.as_bytes())
    }

    fn session_status(&self, sid: u32) -> Option<SessionStatus> {
        let session = self.sessions.get(&sid)?;
        Some(SessionStatus {
            sid,
            state: session.state,
            rounds: session.rounds,
            staged_pages: session.staged_pages,
            overwritten_pages: session.overwritten_pages,
            bytes_staged: session.bytes_staged,
            decrypts: 0,
            scrubs: 0,
            live_frames: 0,
            target_pid: session.target_pid,
        })
    }

    fn fault_decrypt(&mut self, _sid: u32, _vpage: u64) -> Result<Option<[u8; PAGE_SIZE]>, MigError> {
        Ok(None)
    }
}

const _: () = assert!(MSIZE == 1_048_576, "1 MiB 9P message for one-write snapshots");
const _: () = assert!(MAX_SNAP_BYTES == 1_048_552, "ESNAPTOOBIG names the one-write limit");
const _: () = assert!(RECLAIM_FLAG_LIVE_SWAP == 1, "LIVE_SWAP flag");
