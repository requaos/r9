use crypto::identity::RootPin;

use crate::codec::{read_u32, read_u64, write_u32, write_u64, HardState, HARD_STATE_LEN};
use crate::log::{validate_log_chain, LogEntry, LOG_MIN_LEN, MAX_LOG_ENTRY_LEN};
use crate::membership::{Membership, SignedBootstrapPermit, StaticConfig, MEMBERSHIP_LEN};
use crate::snapshot::Snapshot;
use crate::{Error, Hash, Id, Result, ZERO_HASH, ZERO_ID};

pub use venti::blockdev::{
    require_durable, BlockDevice, DevError, DurableBlockDevice, DurabilityCapability,
};

const HARD_SLOT_SIZE: usize = 256;
const HARD_SLOTS: usize = 2;
const HARD_SLOT_MAGIC: &[u8; 8] = b"R9DSHST1";
const HARD_SLOT_HEADER: usize = 24;
const MEMBER_OFFSET: u64 = 512;
const LOG_OFFSET: u64 = 4096;
const LOG_FRAME_HEADER: usize = 8;
const SNAP_SLOT_MAGIC: &[u8; 8] = b"R9DSNP01";
const SNAP_SLOT_HEADER: usize = 24;
const MIN_DEVICE_SIZE: u64 = 16 * 1024;

#[derive(Clone, Debug)]
struct Layout {
    snapshot_base: u64,
    snapshot_slot_size: u64,
}

impl Layout {
    fn new(size: u64) -> Result<Self> {
        if size < MIN_DEVICE_SIZE {
            return Err(Error::new("domstate store: device too small"));
        }
        let snapshot_base = (size / 2) & !4095u64;
        if snapshot_base <= LOG_OFFSET + 4096 {
            return Err(Error::new("domstate store: device too small for log"));
        }
        let snapshot_region = size - snapshot_base;
        let snapshot_slot_size = snapshot_region / 2;
        if snapshot_slot_size <= SNAP_SLOT_HEADER as u64 + 64 {
            return Err(Error::new("domstate store: device too small for snapshot slots"));
        }
        let _ = size;
        Ok(Self { snapshot_base, snapshot_slot_size })
    }
    fn snapshot_slot_base(&self, slot: usize) -> u64 {
        self.snapshot_base + self.snapshot_slot_size * slot as u64
    }
}

#[derive(Clone, Debug)]
pub struct AuthenticatedSnapshot {
    pub previous: StaticConfig,
    pub replacement: SignedBootstrapPermit,
    pub snapshot: Snapshot,
    pub entries: Vec<LogEntry>,
}

#[derive(Clone, Debug)]
pub enum BootstrapMode<'a> {
    InitialCluster(&'a SignedBootstrapPermit),
    OfflineReplacement(&'a AuthenticatedSnapshot),
    OpenExisting,
}

pub struct ConsensusStore<D: DurableBlockDevice> {
    dev: D,
    layout: Layout,
    membership: Membership,
    config: StaticConfig,
    hard: HardState,
    snapshot: Option<Snapshot>,
    log: Vec<LogEntry>,
    log_end: u64,
    hard_generation: u64,
    snapshot_generation: u64,
    snapshot_slot: Option<usize>,
}

fn map_dev_error(_: DevError) -> Error {
    Error::new("domstate store: device i/o error")
}

fn read_exact<D: BlockDevice>(dev: &D, offset: u64, len: usize) -> Result<Vec<u8>> {
    let mut out = vec![0u8; len];
    dev.read_at(offset, &mut out).map_err(map_dev_error)?;
    Ok(out)
}

fn write_barrier<D: DurableBlockDevice>(dev: &mut D, offset: u64, bytes: &[u8]) -> Result<()> {
    dev.write_at(offset, bytes).map_err(map_dev_error)?;
    DurableBlockDevice::flush(dev).map_err(map_dev_error)?;
    Ok(())
}

fn all_zero(bytes: &[u8]) -> bool {
    bytes.iter().all(|&b| b == 0)
}

fn hard_slot_bytes(generation: u64, record: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HARD_SLOT_HEADER + record.len());
    out.extend_from_slice(HARD_SLOT_MAGIC);
    write_u64(&mut out, generation);
    write_u32(&mut out, record.len() as u32);
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(record);
    out
}

fn load_hard_slot<D: BlockDevice>(dev: &D, layout: &Layout, slot: usize) -> Result<Option<(u64, HardState)>> {
    let base = (slot * HARD_SLOT_SIZE) as u64;
    let header = read_exact(dev, base, HARD_SLOT_HEADER)?;
    if all_zero(&header) {
        return Ok(None);
    }
    if &header[0..8] != HARD_SLOT_MAGIC {
        return Err(Error::new("domstate store: corrupt hard slot magic"));
    }
    let generation = read_u64(&header, 8);
    if generation == 0 {
        return Err(Error::new("domstate store: zero hard slot generation"));
    }
    let len = read_u32(&header, 16) as usize;
    if len != HARD_STATE_LEN || header[20..24] != [0u8; 4] {
        return Err(Error::new("domstate store: corrupt hard slot header"));
    }
    let record = read_exact(dev, base + HARD_SLOT_HEADER as u64, len)?;
    let hard = HardState::decode(&record)?;
    let _ = layout;
    Ok(Some((generation, hard)))
}

fn load_hard_slots<D: BlockDevice>(dev: &D, layout: &Layout) -> Result<Option<(u64, HardState, usize)>> {
    let mut best: Option<(u64, HardState, usize)> = None;
    for slot in 0..HARD_SLOTS {
        if let Some((generation, hard)) = load_hard_slot(dev, layout, slot)?
            && best.as_ref().is_none_or(|(best_gen, _, _)| generation > *best_gen)
        {
            best = Some((generation, hard, slot));
        }
    }
    Ok(best)
}

fn load_membership<D: BlockDevice>(dev: &D, pin: &RootPin) -> Result<(Membership, StaticConfig)> {
    let raw = read_exact(dev, MEMBER_OFFSET, MEMBERSHIP_LEN)?;
    if all_zero(&raw) {
        return Err(Error::new("domstate store: wiped voter: no initialized signed membership"));
    }
    Membership::decode_verified(&raw, pin)
}

fn snapshot_slot_bytes(generation: u64, record: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(SNAP_SLOT_HEADER + record.len());
    out.extend_from_slice(SNAP_SLOT_MAGIC);
    write_u64(&mut out, generation);
    write_u32(&mut out, record.len() as u32);
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(record);
    out
}

fn load_snapshot_slots<D: BlockDevice>(
    dev: &D,
    layout: &Layout,
    hard: &HardState,
) -> Result<Option<(u64, Snapshot, usize)>> {
    let mut active: Option<(u64, Snapshot, usize)> = None;
    for slot in 0..2usize {
        let base = layout.snapshot_slot_base(slot);
        let header = read_exact(dev, base, SNAP_SLOT_HEADER)?;
        if all_zero(&header) {
            continue;
        }
        if &header[0..8] != SNAP_SLOT_MAGIC {
            return Err(Error::new("domstate store: corrupt snapshot slot magic"));
        }
        let generation = read_u64(&header, 8);
        if generation == 0 {
            return Err(Error::new("domstate store: zero snapshot slot generation"));
        }
        let len = read_u32(&header, 16) as usize;
        if header[20..24] != [0u8; 4] || len == 0 {
            return Err(Error::new("domstate store: corrupt snapshot slot header"));
        }
        if len > layout.snapshot_slot_size as usize - SNAP_SLOT_HEADER {
            return Err(Error::new("domstate store: snapshot slot overflow"));
        }
        let record = read_exact(dev, base + SNAP_SLOT_HEADER as u64, len)?;
        let snapshot = Snapshot::decode(&record)?;
        let matches_hard = hard.snapshot_index != 0
            && snapshot.last_included_index == hard.snapshot_index
            && snapshot.last_included_term == hard.snapshot_term
            && snapshot.digest == hard.snapshot_hash;
        if matches_hard && active.as_ref().is_none_or(|(generation_id, _, _)| generation > *generation_id) {
            active = Some((generation, snapshot, slot));
        }
    }
    if hard.snapshot_index != 0 && active.is_none() {
        return Err(Error::new("domstate store: active snapshot missing or corrupt"));
    }
    Ok(active)
}

fn scan_log<D: BlockDevice>(
    dev: &D,
    layout: &Layout,
    snapshot: Option<&Snapshot>,
) -> Result<(Vec<LogEntry>, u64)> {
    let mut at = LOG_OFFSET;
    let mut entries = Vec::new();
    loop {
        if at + LOG_FRAME_HEADER as u64 > layout.snapshot_base {
            return Err(Error::new("domstate store: log region overflow"));
        }
        let header = read_exact(dev, at, LOG_FRAME_HEADER)?;
        if all_zero(&header) {
            break;
        }
        let len = read_u32(&header, 0) as usize;
        let inv = read_u32(&header, 4);
        if inv != !(len as u32) || !(LOG_MIN_LEN..=MAX_LOG_ENTRY_LEN).contains(&len) {
            return Err(Error::new("domstate store: corrupt log frame header"));
        }
        if at + LOG_FRAME_HEADER as u64 + len as u64 > layout.snapshot_base {
            return Err(Error::new("domstate store: log frame exceeds region"));
        }
        let record = read_exact(dev, at + LOG_FRAME_HEADER as u64, len)?;
        let entry = LogEntry::decode(&record)?;
        entries.push(entry);
        at += LOG_FRAME_HEADER as u64 + len as u64;
    }
    let mut retained = entries;
    if let Some(snapshot) = snapshot {
        if !retained.is_empty() {
            let starts_at_one = retained[0].index == 1
                && retained[0].prev_hash == ZERO_HASH;
            if starts_at_one {
                validate_log_chain(&retained, 1, &ZERO_HASH)?;
            }
            if let Some(pos) = retained.iter().position(|e| e.index == snapshot.last_included_index) {
                if retained[pos].term != snapshot.last_included_term
                    || retained[pos].entry_hash != snapshot.last_included_entry_hash
                {
                    return Err(Error::new("domstate store: snapshot entry does not match log"));
                }
            } else if !starts_at_one && retained[0].index != snapshot.last_included_index + 1 {
                return Err(Error::new("domstate store: log does not start after snapshot"));
            }
            retained.retain(|entry| entry.index > snapshot.last_included_index);
        }
        if !retained.is_empty() {
            validate_log_chain(
                &retained,
                snapshot.last_included_index + 1,
                &snapshot.last_included_entry_hash,
            )?;
        }
    } else {
        if !retained.is_empty() {
            validate_log_chain(&retained, 1, &ZERO_HASH)?;
        }
    }
    Ok((retained, at))
}

impl<D: DurableBlockDevice> ConsensusStore<D> {
    pub fn open_existing(dev: D, pin: &RootPin) -> Result<Self> {
        require_durable(&dev).map_err(|_| Error::new("domstate store: device has no durable barrier"))?;
        let layout = Layout::new(dev.size())?;
        let (membership, config) = load_membership(&dev, pin)?;
        let Some((hard_generation, hard, _hard_slot)) = load_hard_slots(&dev, &layout)? else {
            return Err(Error::new("domstate store: wiped voter: no initialized hard state"));
        };
        if hard.config_digest != config.config_digest {
            return Err(Error::new("domstate store: hard state config digest mismatch"));
        }
        if !config.contains(&hard.local_node_id) {
            return Err(Error::new("domstate store: local node not in static membership"));
        }
        let snapshot_loaded = load_snapshot_slots(&dev, &layout, &hard)?;
        let (snapshot_generation, snapshot, snapshot_slot) = match snapshot_loaded {
            Some((generation_id, snap, slot)) => (generation_id, Some(snap), Some(slot)),
            None => (0, None, None),
        };
        let (log, log_end) = scan_log(&dev, &layout, snapshot.as_ref())?;
        let last_index = log
            .last()
            .map(|e| e.index)
            .or_else(|| snapshot.as_ref().map(|s| s.last_included_index))
            .unwrap_or(0);
        if hard.commit_index > last_index {
            return Err(Error::new("domstate store: commit index beyond durable log"));
        }
        if hard.last_applied_index > hard.commit_index {
            return Err(Error::new("domstate store: applied index beyond commit"));
        }
        if hard.snapshot_index != 0 && hard.last_applied_index < hard.snapshot_index {
            return Err(Error::new("domstate store: applied index before snapshot"));
        }
        Ok(Self {
            dev,
            layout,
            membership,
            config,
            hard,
            snapshot,
            log,
            log_end,
            hard_generation,
            snapshot_generation,
            snapshot_slot,
        })
    }

    pub fn initialize(
        dev: D,
        pin: &RootPin,
        permit: &SignedBootstrapPermit,
        local_node: Id,
        incarnation: u64,
    ) -> Result<Self> {
        require_durable(&dev).map_err(|_| Error::new("domstate store: device has no durable barrier"))?;
        let layout = Layout::new(dev.size())?;
        permit.verify(pin)?;
        let config = permit.config().clone();
        if config.membership_seq != 1 {
            return Err(Error::new("domstate store: initial membership_seq must be 1"));
        }
        if !config.contains(&local_node) {
            return Err(Error::new("domstate store: local node not in static membership"));
        }
        if incarnation == 0 {
            return Err(Error::new("domstate store: local incarnation must be nonzero"));
        }
        if load_hard_slots(&dev, &layout)?.is_some() {
            return Err(Error::new("domstate store: already initialized"));
        }
        let member_bytes = read_exact(&dev, MEMBER_OFFSET, MEMBERSHIP_LEN)?;
        if !all_zero(&member_bytes) {
            return Err(Error::new("domstate store: already initialized"));
        }
        let hard = HardState {
            current_term: 1,
            voted_for: None,
            config_digest: config.config_digest,
            commit_index: 0,
            last_applied_index: 0,
            snapshot_index: 0,
            snapshot_term: 0,
            snapshot_hash: ZERO_HASH,
            local_node_id: local_node,
            local_node_incarnation: incarnation,
        };
        let mut dev = dev;
        write_barrier(&mut dev, MEMBER_OFFSET, &permit.membership().encode())?;
        let slot = 0usize;
        let bytes = hard_slot_bytes(1, &hard.encode());
        write_barrier(&mut dev, (slot * HARD_SLOT_SIZE) as u64, &bytes)?;
        Ok(Self {
            dev,
            layout,
            membership: permit.membership().clone(),
            config,
            hard,
            snapshot: None,
            log: Vec::new(),
            log_end: LOG_OFFSET,
            hard_generation: 1,
            snapshot_generation: 0,
            snapshot_slot: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn offline_replace(
        dev: D,
        pin: &RootPin,
        auth: &AuthenticatedSnapshot,
        local_node: Id,
        incarnation: u64,
    ) -> Result<Self> {
        require_durable(&dev).map_err(|_| Error::new("domstate store: device has no durable barrier"))?;
        let layout = Layout::new(dev.size())?;
        auth.replacement.verify(pin)?;
        let config = auth.replacement.config().clone();
        if config.membership_seq <= auth.previous.membership_seq {
            return Err(Error::new("domstate store: replacement membership_seq must be higher"));
        }
        if config.domain != auth.previous.domain
            || config.cluster_id != auth.previous.cluster_id
            || config.issuer_id != auth.previous.issuer_id
        {
            return Err(Error::new("domstate store: replacement changes domain, cluster, or issuer"));
        }
        if !config.contains(&local_node) {
            return Err(Error::new("domstate store: local node not in replacement membership"));
        }
        if incarnation == 0 {
            return Err(Error::new("domstate store: local incarnation must be nonzero"));
        }
        auth.snapshot.verify_against(&config)?;
        let mut entries = auth.entries.clone();
        if let Some(first) = entries.first()
            && first.index != auth.snapshot.last_included_index + 1
        {
            return Err(Error::new("domstate store: replacement log does not follow snapshot"));
        }
        validate_log_chain(
            &entries,
            auth.snapshot.last_included_index + 1,
            &auth.snapshot.last_included_entry_hash,
        )?;
        entries.shrink_to_fit();

        // If the device already carries a store, the caller's previous config must match it.
        let existing_member = read_exact(&dev, MEMBER_OFFSET, MEMBERSHIP_LEN)?;
        if !all_zero(&existing_member) {
            let (_, existing_cfg) = Membership::decode_verified(&existing_member, pin)?;
            if existing_cfg.config_digest != auth.previous.config_digest
                || existing_cfg.membership_seq != auth.previous.membership_seq
            {
                return Err(Error::new("domstate store: replacement previous config mismatch"));
            }
        }

        let hard = HardState {
            current_term: 1,
            voted_for: None,
            config_digest: config.config_digest,
            commit_index: auth.snapshot.last_included_index,
            last_applied_index: auth.snapshot.last_included_index,
            snapshot_index: auth.snapshot.last_included_index,
            snapshot_term: auth.snapshot.last_included_term,
            snapshot_hash: auth.snapshot.digest,
            local_node_id: local_node,
            local_node_incarnation: incarnation,
        };
        let mut dev = dev;
        write_barrier(&mut dev, MEMBER_OFFSET, &auth.replacement.membership().encode())?;
        let snap_bytes = snapshot_slot_bytes(1, &auth.snapshot.encode());
        if snap_bytes.len() > layout.snapshot_slot_size as usize {
            return Err(Error::new("domstate store: snapshot exceeds slot"));
        }
        write_barrier(&mut dev, layout.snapshot_slot_base(0), &snap_bytes)?;
        write_barrier(&mut dev, 0, &hard_slot_bytes(1, &hard.encode()))?;

        let mut log_bytes = Vec::new();
        for entry in &entries {
            let record = entry.encode();
            write_u32(&mut log_bytes, record.len() as u32);
            write_u32(&mut log_bytes, !(record.len() as u32));
            log_bytes.extend_from_slice(&record);
        }
        if LOG_OFFSET + log_bytes.len() as u64 + LOG_FRAME_HEADER as u64 > layout.snapshot_base {
            return Err(Error::new("domstate store: replacement log exceeds region"));
        }
        let log_end = LOG_OFFSET + log_bytes.len() as u64;
        if !log_bytes.is_empty() {
            dev.write_at(LOG_OFFSET, &log_bytes).map_err(map_dev_error)?;
        }
        let zero_len = (layout.snapshot_base - log_end) as usize;
        if zero_len > 0 {
            let zeros = vec![0u8; zero_len];
            dev.write_at(log_end, &zeros).map_err(map_dev_error)?;
        }
        DurableBlockDevice::flush(&mut dev).map_err(map_dev_error)?;
        Ok(Self {
            dev,
            layout,
            membership: auth.replacement.membership().clone(),
            config,
            hard,
            snapshot: Some(auth.snapshot.clone()),
            log: entries,
            log_end,
            hard_generation: 1,
            snapshot_generation: 1,
            snapshot_slot: Some(0),
        })
    }

    pub fn open_with_mode(
        dev: D,
        pin: &RootPin,
        mode: BootstrapMode<'_>,
        local_node: Id,
        incarnation: u64,
    ) -> Result<Self> {
        match mode {
            BootstrapMode::InitialCluster(permit) => {
                Self::initialize(dev, pin, permit, local_node, incarnation)
            }
            BootstrapMode::OfflineReplacement(auth) => {
                Self::offline_replace(dev, pin, auth, local_node, incarnation)
            }
            BootstrapMode::OpenExisting => {
                let store = Self::open_existing(dev, pin)?;
                if local_node != ZERO_ID && local_node != store.hard.local_node_id {
                    return Err(Error::new("domstate store: local node mismatch"));
                }
                Ok(store)
            }
        }
    }

    pub fn recover(dev: D, pin: &RootPin) -> Result<Self> {
        Self::open_existing(dev, pin)
    }

    pub fn config(&self) -> &StaticConfig {
        &self.config
    }
    pub fn membership(&self) -> &Membership {
        &self.membership
    }
    pub fn hard_state(&self) -> &HardState {
        &self.hard
    }
    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.snapshot.as_ref()
    }
    pub fn entries(&self) -> &[LogEntry] {
        &self.log
    }
    pub fn dev(&self) -> &D {
        &self.dev
    }
    pub fn dev_mut(&mut self) -> &mut D {
        &mut self.dev
    }
    pub fn into_dev(self) -> D {
        self.dev
    }

    pub fn last_log_index(&self) -> u64 {
        self.log
            .last()
            .map(|e| e.index)
            .or_else(|| self.snapshot.as_ref().map(|s| s.last_included_index))
            .unwrap_or(0)
    }

    pub fn last_log_term(&self) -> u64 {
        self.log
            .last()
            .map(|e| e.term)
            .or_else(|| self.snapshot.as_ref().map(|s| s.last_included_term))
            .unwrap_or(0)
    }

    pub fn last_log_hash(&self) -> Hash {
        self.log
            .last()
            .map(|e| e.entry_hash)
            .or_else(|| self.snapshot.as_ref().map(|s| s.last_included_entry_hash))
            .unwrap_or(ZERO_HASH)
    }

    pub fn entry_at(&self, index: u64) -> Option<&LogEntry> {
        self.log.iter().find(|entry| entry.index == index)
    }

    pub fn load_hard_state(&self) -> Result<HardState> {
        let Some((_, hard, _)) = load_hard_slots(&self.dev, &self.layout)? else {
            return Err(Error::new("domstate store: wiped voter: no initialized hard state"));
        };
        Ok(hard)
    }

    pub fn persist_hard_state(&mut self, state: HardState) -> Result<()> {
        state.validate()?;
        if state.config_digest != self.config.config_digest {
            return Err(Error::new("domstate store: hard state config digest mismatch"));
        }
        if !self.config.contains(&state.local_node_id) {
            return Err(Error::new("domstate store: local node not in static membership"));
        }
        let generation = self.hard_generation.wrapping_add(1).max(1);
        let slot = ((generation - 1) % HARD_SLOTS as u64) as usize;
        let bytes = hard_slot_bytes(generation, &state.encode());
        write_barrier(&mut self.dev, (slot * HARD_SLOT_SIZE) as u64, &bytes)?;
        self.hard = state;
        self.hard_generation = generation;
        Ok(())
    }

    pub fn persist_commit_index(&mut self, commit_index: u64) -> Result<()> {
        let mut hard = self.hard.clone();
        if commit_index < hard.last_applied_index {
            return Err(Error::new("domstate store: commit index before applied index"));
        }
        if commit_index > self.last_log_index() {
            return Err(Error::new("domstate store: commit index beyond log"));
        }
        hard.commit_index = commit_index;
        self.persist_hard_state(hard)
    }

    pub fn persist_applied_index(&mut self, applied_index: u64) -> Result<()> {
        let mut hard = self.hard.clone();
        if applied_index < hard.last_applied_index {
            return Err(Error::new("domstate store: applied index regressed"));
        }
        if applied_index > hard.commit_index {
            return Err(Error::new("domstate store: applied index beyond commit"));
        }
        hard.last_applied_index = applied_index;
        self.persist_hard_state(hard)
    }

    pub fn append(&mut self, entry: LogEntry) -> Result<()> {
        let record = entry.encode();
        let decoded = LogEntry::decode(&record)?;
        if decoded != entry {
            return Err(Error::new("domstate store: log entry hash mismatch"));
        }
        let expected_index = self.last_log_index().saturating_add(1);
        let expected_prev = self.last_log_hash();
        if entry.index != expected_index {
            return Err(Error::new("domstate store: non-contiguous log append"));
        }
        if entry.prev_hash != expected_prev {
            return Err(Error::new("domstate store: log append prev_hash mismatch"));
        }
        let frame_len = LOG_FRAME_HEADER + record.len();
        if self.log_end + frame_len as u64 > self.layout.snapshot_base {
            return Err(Error::new("domstate store: log region full"));
        }
        let mut frame = Vec::with_capacity(frame_len);
        write_u32(&mut frame, record.len() as u32);
        write_u32(&mut frame, !(record.len() as u32));
        frame.extend_from_slice(&record);
        write_barrier(&mut self.dev, self.log_end, &frame)?;
        self.log.push(entry);
        self.log_end += frame_len as u64;
        Ok(())
    }

    pub fn truncate_uncommitted(&mut self, keep_index: u64) -> Result<()> {
        if self.log.is_empty() {
            return Ok(());
        }
        if keep_index < self.snapshot.as_ref().map(|s| s.last_included_index).unwrap_or(0) {
            return Err(Error::new("domstate store: truncate before snapshot"));
        }
        let keep = self.log.iter().take_while(|entry| entry.index <= keep_index).count();
        if keep == self.log.len() {
            return Ok(());
        }
        let mut new_end = LOG_OFFSET;
        for entry in &self.log[..keep] {
            new_end += (LOG_FRAME_HEADER + entry.encode().len()) as u64;
        }
        let old_end = self.log_end;
        if old_end > new_end {
            let zeros = vec![0u8; (old_end - new_end) as usize];
            self.dev.write_at(new_end, &zeros).map_err(map_dev_error)?;
        }
        DurableBlockDevice::flush(&mut self.dev).map_err(map_dev_error)?;
        self.log.truncate(keep);
        self.log_end = new_end;
        Ok(())
    }

    pub fn write_snapshot(&mut self, snapshot: Snapshot) -> Result<()> {
        let record = snapshot.encode();
        let decoded = Snapshot::decode(&record)?;
        if decoded != snapshot {
            return Err(Error::new("domstate store: snapshot digest mismatch"));
        }
        let generation = self.snapshot_generation.wrapping_add(1).max(1);
        let slot = if self.snapshot_slot == Some(0) { 1 } else { 0 };
        let bytes = snapshot_slot_bytes(generation, &record);
        if bytes.len() > self.layout.snapshot_slot_size as usize {
            return Err(Error::new("domstate store: snapshot exceeds slot"));
        }
        write_barrier(&mut self.dev, self.layout.snapshot_slot_base(slot), &bytes)?;
        self.snapshot = Some(snapshot);
        self.snapshot_generation = generation;
        self.snapshot_slot = Some(slot);
        Ok(())
    }

    pub fn read_snapshot(&self) -> Result<Option<Snapshot>> {
        let Some((_, hard, _)) = load_hard_slots(&self.dev, &self.layout)? else {
            return Err(Error::new("domstate store: wiped voter: no initialized hard state"));
        };
        Ok(load_snapshot_slots(&self.dev, &self.layout, &hard)?.map(|(_, snapshot, _)| snapshot))
    }

    pub fn compact_log(&mut self, through_index: u64) -> Result<()> {
        let keep = self.log.iter().position(|entry| entry.index > through_index).unwrap_or(self.log.len());
        if keep == 0 && self.log.is_empty() {
            return Ok(());
        }
        let new_entries: Vec<LogEntry> = self.log[keep..].to_vec();
        let old_end = self.log_end;
        let mut buf = Vec::new();
        for entry in &new_entries {
            let record = entry.encode();
            write_u32(&mut buf, record.len() as u32);
            write_u32(&mut buf, !(record.len() as u32));
            buf.extend_from_slice(&record);
        }
        let new_end = LOG_OFFSET + buf.len() as u64;
        if new_end > self.layout.snapshot_base {
            return Err(Error::new("domstate store: compacted log exceeds region"));
        }
        if !buf.is_empty() {
            self.dev.write_at(LOG_OFFSET, &buf).map_err(map_dev_error)?;
        }
        if old_end > new_end {
            let zeros = vec![0u8; (old_end - new_end) as usize];
            self.dev.write_at(new_end, &zeros).map_err(map_dev_error)?;
        }
        DurableBlockDevice::flush(&mut self.dev).map_err(map_dev_error)?;
        self.log = new_entries;
        self.log_end = new_end;
        Ok(())
    }
}

const _: () = assert!(HARD_SLOT_SIZE >= HARD_SLOT_HEADER + HARD_STATE_LEN);
const _: () = assert!(MEMBER_OFFSET + MEMBERSHIP_LEN as u64 <= LOG_OFFSET);
