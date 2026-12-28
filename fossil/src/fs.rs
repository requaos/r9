//! Fossil path operations over Venti.
//!
//! Paths are byte strings split on `/`, ignoring empty components. Changes
//! propagate through parent directory scores to Venti's `user_root`. Rename
//! saves the destination before tombstoning the source, so an interruption
//! between saves leaves both names reachable.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use ds::tpht::store::{BoxedStore, TphtStore};
use venti::VentiError;
use venti::blockdev::BlockDevice;
use venti::disk_index::{DiskIndex, DiskIndexStats, format_index};
use venti::format as venti_format;
use venti::index::{IndexError, WORDS};
use venti::plan::{PlanError, SizingPlan};
use venti::score::Score;
use venti::store::{OpenOptions, PutOptions, VentiStore};

use venti::compress::CompressLevel;
use venti::tag::BlockType;

use crate::cache::BlockCache;
use crate::dir::{DIR_HEADER_SIZE, DIR_MAGIC, DIR_VERSION, Dir, DirEntry, KIND_DIR, KIND_FILE};
use crate::rbac::{self, CompiledPolicy, OpenHandle, RbacCaller, RbacEnforcer};
use crate::snapshot::{self, Retention, Snapshot, SnapshotTable};
use crate::tree::{self, ZERO_SCORE};
use crate::{FossilError, Result};
use r9_rbac::PermMask;

/// The longest path this layer accepts: 16,384 bytes.
pub const PATHMAX: usize = 16_384;

/// What a filesystem is opened with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FsOptions {
    /// The store index's memory budget in bytes.
    pub budget_bytes: u64,
    /// The block cache's capacity in bytes.
    pub cache_bytes: usize,
}

impl FsOptions {
    pub const fn new(budget_bytes: u64, cache_bytes: usize) -> FsOptions {
        FsOptions { budget_bytes, cache_bytes }
    }
}

/// A valid sizing plan for a disk-index store, whose in-memory index budget
/// is not spent; retry with the plan's own minimum when the RAM budget is
/// below the in-memory floors.
fn disk_sizing(dev_size: u64, arena_shift: u8, budget_bytes: u64) -> Result<SizingPlan> {
    match SizingPlan::for_store(dev_size, arena_shift, budget_bytes) {
        Ok(plan) => Ok(plan),
        Err(VentiError::Plan(PlanError::NoMemory { needed, .. })) => {
            Ok(SizingPlan::for_store(dev_size, arena_shift, needed)?)
        }
        Err(error) => Err(error.into()),
    }
}

/// A directory on a path: its bytes, its file root and its logical size.
#[derive(Clone)]
struct Loaded {
    dir: Dir,
    score: Score,
    size: u64,
}

/// The directories a path walked through, from the root's child down to the
/// target's parent, and the target entry (if it exists).
struct Walk {
    chain: Vec<Loaded>,
    names: Vec<Vec<u8>>,
    entry: Option<DirEntry>,
}

/// The filesystem over one Venti store.
pub struct Fs<D: BlockDevice, S: TphtStore<WORDS>> {
    store: VentiStore<D, S>,
    cache: BlockCache,
    root: Loaded,
    mtime: u64,
    rbac: Option<RbacEnforcer>,
}

impl<D: BlockDevice> Fs<D, BoxedStore<WORDS>> {
    /// Format `dev` and create an empty root directory.
    pub fn format(dev: D, options: FsOptions) -> Result<Fs<D, BoxedStore<WORDS>>> {
        let mut dev = dev;
        venti_format::format(&mut dev)?;
        let (mut store, _) = VentiStore::open_heap(
            dev,
            OpenOptions { budget_bytes: options.budget_bytes, sizing: None },
        )?;
        let mut dir = Dir::new();
        let (score, size) = tree::write(&mut store, &ZERO_SCORE, 0, 0, dir.bytes())?;
        store.set_user_root(&score)?;
        dir.mark_saved();
        Ok(Fs {
            store,
            cache: BlockCache::new(options.cache_bytes),
            root: Loaded { dir, score, size },
            mtime: 0,
            rbac: None,
        })
    }

    /// Open a formatted filesystem; a store with no `user_root` is
    /// [`FossilError::Unformatted`].
    pub fn open(dev: D, options: FsOptions) -> Result<Fs<D, BoxedStore<WORDS>>> {
        let (store, _) = VentiStore::open_heap(
            dev,
            OpenOptions { budget_bytes: options.budget_bytes, sizing: None },
        )?;
        Fs::from_store(store, options)
    }

    /// Use one sizing plan for the index and cache. It must match the device geometry.
    pub fn open_with(dev: D, plan: SizingPlan) -> Result<Fs<D, BoxedStore<WORDS>>> {
        let cache_bytes = usize::try_from(plan.cache_bytes).map_err(|_| FossilError::TooLarge)?;
        let options = FsOptions::new(plan.budget_bytes, cache_bytes);
        let (store, _) = VentiStore::open_heap(
            dev,
            OpenOptions { budget_bytes: plan.budget_bytes, sizing: Some(plan) },
        )?;
        Fs::from_store(store, options)
    }

    /// Format both devices (`R9VENTI1` and `R9VIDX01`) and create an empty
    /// root over a disk-backed score index.
    pub fn format_with_disk_index<I: BlockDevice + 'static>(
        mut dev: D,
        mut index_dev: I,
        options: FsOptions,
    ) -> Result<Fs<D, BoxedStore<WORDS>>> {
        let geometry = venti_format::format(&mut dev)?;
        format_index(&mut index_dev, geometry.block_count).map_err(VentiError::from)?;
        let index = DiskIndex::open(index_dev, options.budget_bytes).map_err(VentiError::from)?;
        let sizing = disk_sizing(dev.size(), geometry.arena_shift, options.budget_bytes)?;
        let (mut store, _) = VentiStore::open_with_index(
            dev,
            index,
            OpenOptions { budget_bytes: options.budget_bytes, sizing: Some(sizing) },
        )?;
        let mut dir = Dir::new();
        let (score, size) = tree::write(&mut store, &ZERO_SCORE, 0, 0, dir.bytes())?;
        store.set_user_root(&score)?;
        store.flush()?;
        dir.mark_saved();
        Ok(Fs {
            store,
            cache: BlockCache::new(options.cache_bytes),
            root: Loaded { dir, score, size },
            mtime: 0,
            rbac: None,
        })
    }

    /// Open a formatted filesystem over a disk-backed score index.
    pub fn open_with_disk_index<I: BlockDevice + 'static>(
        dev: D,
        index_dev: I,
        options: FsOptions,
    ) -> Result<Fs<D, BoxedStore<WORDS>>> {
        let (geometry, _) = venti_format::open(&dev)?;
        let index = DiskIndex::open(index_dev, options.budget_bytes).map_err(VentiError::from)?;
        if index.store_block_count() != geometry.block_count {
            return Err(VentiError::Index(IndexError::BadFormat("disk index store blocks")).into());
        }
        let sizing = disk_sizing(dev.size(), geometry.arena_shift, options.budget_bytes)?;
        let (store, _) = VentiStore::open_with_index(
            dev,
            index,
            OpenOptions { budget_bytes: options.budget_bytes, sizing: Some(sizing) },
        )?;
        Fs::from_store(store, options)
    }
}

impl<D: BlockDevice, S: TphtStore<WORDS>> Fs<D, S> {
    /// Open a filesystem over an already-open store.
    pub fn from_store(store: VentiStore<D, S>, options: FsOptions) -> Result<Fs<D, S>> {
        let root_score = store.user_root().ok_or(FossilError::Unformatted)?;
        let mut cache = BlockCache::new(options.cache_bytes);
        let size = discover_root_size(&store, &mut cache, &root_score)?;
        let bytes = read_exact(&store, &mut cache, &root_score, size)?;
        let dir = Dir::from_bytes(bytes)?;
        Ok(Fs { store, cache, root: Loaded { dir, score: root_score, size }, mtime: 0, rbac: None })
    }

    /// The root directory file's score.
    pub fn root(&self) -> Score {
        self.root.score
    }

    /// Commit the live root as a snapshot named `name` at `epoch` and
    /// `level`; returns the committed (live) root.  The tree's blocks are
    /// already in Venti, so a commit costs one table block and the header.
    pub fn commit(&mut self, name: &[u8], epoch: u64, level: CompressLevel) -> Result<Score> {
        let live = self.root.score;
        let mut table = self.snapshot_table()?.append(Snapshot {
            name: name.to_vec(),
            epoch,
            level: snapshot::level_byte(level),
            root: live,
        })?;
        table.retain(&snapshot::plan_retention(&table.rows, Retention::default()));
        let bytes = table.encode()?;
        let outcome = self.store.put_with(PutOptions::new(BlockType::Meta, level), &bytes)?;
        self.store.set_aux_root(&outcome.score)?;
        self.store.flush()?;
        Ok(live)
    }

    /// Alias for [`Fs::commit`]: snapshot the live root and flush both devices.
    pub fn snapshot(&mut self, name: &[u8], epoch: u64, level: CompressLevel) -> Result<Score> {
        self.commit(name, epoch, level)
    }

    /// Flush the data device and any backing index device.
    pub fn flush(&mut self) -> Result<()> {
        self.store.flush()?;
        Ok(())
    }

    /// Super-blocks replayed from the tail when this filesystem was opened.
    pub fn replay_blocks(&self) -> u64 {
        self.store.report().replay_blocks
    }

    /// `"disk"` for a disk-backed index, `"mem"` for the in-memory index.
    pub fn index_mode(&self) -> &'static str {
        if self.store.index_stats().is_some() { "disk" } else { "mem" }
    }

    /// Disk-index counters, when this filesystem uses a disk index.
    pub fn disk_index_stats(&self) -> Option<DiskIndexStats> {
        self.store.index_stats()
    }

    /// The roots GC must mark: the live root, the snapshot table's own block
    /// and every retained snapshot's root, deduplicated, live first.
    ///
    /// A corrupt table is refused: a set that silently lost a snapshot's
    /// root would let GC free blocks a snapshot still names.
    pub fn surviving_roots(&self) -> Result<Vec<Score>> {
        let mut roots = Vec::new();
        roots.push(self.root.score);
        if let Some(table) = self.store.aux_root() {
            roots.push(table);
        }
        for row in self.snapshot_table()?.rows.iter().rev() {
            roots.push(row.root);
        }
        let mut unique: Vec<Score> = Vec::with_capacity(roots.len());
        for score in roots {
            if !unique.contains(&score) {
                unique.push(score);
            }
        }
        Ok(unique)
    }

    /// The committed snapshots, oldest first.
    pub fn snapshots(&self) -> Result<Vec<Snapshot>> {
        Ok(self.snapshot_table()?.rows)
    }

    /// The snapshot table; empty when the header carries no `aux_root`.
    pub fn snapshot_table(&self) -> Result<SnapshotTable> {
        match self.store.aux_root() {
            None => Ok(SnapshotTable::new()),
            Some(score) => SnapshotTable::decode(&self.store.get(&score)?),
        }
    }

    /// A read-only view of the tree as of `root`.
    pub fn at(&self, root: Score) -> Result<SnapshotView<'_, D, S>> {
        let mut cache = BlockCache::new(0);
        let size = discover_root_size(&self.store, &mut cache, &root)?;
        let bytes = read_exact(&self.store, &mut cache, &root, size)?;
        Dir::from_bytes(bytes)?;
        Ok(SnapshotView { fs: self, root, size })
    }

    /// Set the modification time every new record carries.
    pub fn set_mtime(&mut self, mtime: u64) {
        self.mtime = mtime;
    }

    /// Attach a verified `R9RBAC\0\0` policy for the principal-aware `_as`
    /// methods. Ordinary path operations do not consult the policy.
    pub fn attach_rbac(&mut self, policy: CompiledPolicy) {
        self.rbac = Some(RbacEnforcer::new(policy));
    }

    /// Attach an enforcer that already carries its generation.
    pub fn attach_rbac_enforcer(&mut self, enforcer: RbacEnforcer) {
        self.rbac = Some(enforcer);
    }

    /// Stop policy revalidation. Open handles still enforce their requested masks.
    pub fn detach_rbac(&mut self) {
        self.rbac = None;
    }

    pub fn rbac(&self) -> Option<&RbacEnforcer> {
        self.rbac.as_ref()
    }

    pub fn rbac_policy(&self) -> Option<&CompiledPolicy> {
        self.rbac.as_ref().map(RbacEnforcer::policy)
    }

    /// Replaces the active policy atomically; `policy_seq` may not go
    /// backwards. Returns the new local generation.
    pub fn install_rbac_policy(&mut self, policy: CompiledPolicy) -> Result<u64> {
        self.rbac.as_mut().ok_or(FossilError::PermissionDenied)?.swap(policy)
    }

    /// The local generation of the attached policy.
    pub fn rbac_policy_gen(&self) -> Option<u64> {
        self.rbac.as_ref().map(RbacEnforcer::generation)
    }

    fn authorize(&self, caller: RbacCaller, path: &[u8], need: PermMask) -> Result<()> {
        match &self.rbac {
            Some(enforcer) => enforcer.check(&caller, path, need),
            None => Ok(()),
        }
    }

    fn authorize_parent(&self, caller: RbacCaller, path: &[u8], need: PermMask) -> Result<()> {
        match &self.rbac {
            Some(enforcer) => enforcer.check(&caller, &rbac::parent_path(path), need),
            None => Ok(()),
        }
    }

    /// `lookup` with a principal-scoped `STAT` check.
    pub fn lookup_as(&mut self, caller: RbacCaller, path: &[u8]) -> Result<DirEntry> {
        self.authorize(caller, path, PermMask::STAT)?;
        self.lookup(path)
    }

    /// `read` with a principal-scoped `READ` check.
    pub fn read_as(
        &mut self,
        caller: RbacCaller,
        path: &[u8],
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize> {
        self.authorize(caller, path, PermMask::READ)?;
        self.read(path, offset, buf)
    }

    /// `write` with a principal-scoped `WRITE` check.
    pub fn write_as(
        &mut self,
        caller: RbacCaller,
        path: &[u8],
        offset: u64,
        data: &[u8],
    ) -> Result<()> {
        self.authorize(caller, path, PermMask::WRITE)?;
        self.write(path, offset, data)
    }

    /// Atomically truncate an existing regular file at `path` to zero bytes
    /// after checking `WRITE` permission on `path`.
    pub fn truncate_to_zero_as(&mut self, caller: RbacCaller, path: &[u8]) -> Result<()> {
        self.authorize(caller, path, PermMask::WRITE)?;
        self.truncate_to_zero(path)
    }

    /// `create` with a `CREATE` check on the parent scope.
    pub fn create_as(&mut self, caller: RbacCaller, path: &[u8]) -> Result<DirEntry> {
        self.authorize_parent(caller, path, PermMask::CREATE)?;
        self.create(path)
    }

    /// `mkdir` with a `CREATE` check on the parent scope.
    pub fn mkdir_as(&mut self, caller: RbacCaller, path: &[u8]) -> Result<DirEntry> {
        self.authorize_parent(caller, path, PermMask::CREATE)?;
        self.mkdir(path)
    }

    /// `remove` with a `REMOVE` check on the parent scope.
    pub fn remove_as(&mut self, caller: RbacCaller, path: &[u8]) -> Result<()> {
        self.authorize_parent(caller, path, PermMask::REMOVE)?;
        self.remove(path)
    }

    /// `rename` needs `REMOVE` on the source parent and `CREATE` on the
    /// destination parent.
    pub fn rename_as(&mut self, caller: RbacCaller, from: &[u8], to: &[u8]) -> Result<()> {
        self.authorize_parent(caller.clone(), from, PermMask::REMOVE)?;
        self.authorize_parent(caller, to, PermMask::CREATE)?;
        self.rename(from, to)
    }

    /// `list` with a principal-scoped `READ` check on the directory.
    pub fn list_as<F: FnMut(&DirEntry)>(
        &mut self,
        caller: RbacCaller,
        path: &[u8],
        f: F,
    ) -> Result<usize> {
        self.authorize(caller, path, PermMask::READ)?;
        self.list(path, f)
    }

    /// Opens `path` for a declared `requested` mask and returns a handle
    /// that is re-validated after every policy swap.
    pub fn open_as(
        &mut self,
        caller: RbacCaller,
        path: &[u8],
        requested: PermMask,
    ) -> Result<OpenHandle> {
        match &self.rbac {
            Some(enforcer) => rbac::open_handle(enforcer, caller, path, requested),
            None => Ok(rbac::open_unchecked(path, caller, requested)),
        }
    }

    /// Reads through an already-open handle; a withdrawn `READ` bit fails
    /// on this call, before any bytes are read.
    pub fn read_open_as(
        &mut self,
        handle: &mut OpenHandle,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize> {
        self.fence_handle(handle, PermMask::READ)?;
        self.read(handle.path(), offset, buf)
    }

    /// Writes through an already-open handle; a withdrawn `WRITE` bit
    /// fails on this call, before any bytes are written.
    pub fn write_open_as(
        &mut self,
        handle: &mut OpenHandle,
        offset: u64,
        data: &[u8],
    ) -> Result<()> {
        self.fence_handle(handle, PermMask::WRITE)?;
        self.write(handle.path(), offset, data)
    }

    fn fence_handle(&self, handle: &mut OpenHandle, need: PermMask) -> Result<()> {
        if !handle.requested_perms().contains(need) {
            return Err(FossilError::PermissionDenied);
        }
        if let Some(enforcer) = &self.rbac {
            handle.revalidate(enforcer)?;
        }
        Ok(())
    }

    /// The store, for a caller that reopens the image.
    pub fn into_store(self) -> VentiStore<D, S> {
        self.store
    }

    /// Create a file at `path`; an existing entry is [`FossilError::Exists`].
    pub fn create(&mut self, path: &[u8]) -> Result<DirEntry> {
        let parts = components(path)?;
        if parts.is_empty() {
            return Err(FossilError::Exists);
        }
        let mut walk = self.walk(&parts)?;
        if walk.entry.is_some() {
            return Err(FossilError::Exists);
        }
        let entry = DirEntry::file(parts[parts.len() - 1].to_vec(), ZERO_SCORE, 0, self.mtime);
        let mut staged_root = self.root.clone();
        Self::parent_push(&mut staged_root, &mut walk, &entry)?;
        self.save_chain(staged_root, &mut walk)?;
        Ok(entry)
    }

    /// Create a directory at `path`.
    pub fn mkdir(&mut self, path: &[u8]) -> Result<DirEntry> {
        let parts = components(path)?;
        if parts.is_empty() {
            return Err(FossilError::Exists);
        }
        let mut walk = self.walk(&parts)?;
        if walk.entry.is_some() {
            return Err(FossilError::Exists);
        }
        let dir = Dir::new();
        let (score, size) = tree::build(&mut self.store, dir.bytes())?;
        let entry = DirEntry::dir(parts[parts.len() - 1].to_vec(), score, size, self.mtime);
        let mut staged_root = self.root.clone();
        Self::parent_push(&mut staged_root, &mut walk, &entry)?;
        self.save_chain(staged_root, &mut walk)?;
        Ok(entry)
    }

    /// Write `data` at `offset` in an existing file.
    pub fn write(&mut self, path: &[u8], offset: u64, data: &[u8]) -> Result<()> {
        let parts = components(path)?;
        if parts.is_empty() {
            return Err(FossilError::IsDir);
        }
        let mut walk = self.walk(&parts)?;
        let entry = walk.entry.clone().ok_or(FossilError::NotFound)?;
        if entry.kind != KIND_FILE {
            return Err(FossilError::IsDir);
        }
        if data.is_empty() {
            return Ok(());
        }
        let (score, size) = tree::write(&mut self.store, &entry.score, entry.size, offset, data)?;
        let fresh = DirEntry::file(parts[parts.len() - 1].to_vec(), score, size, self.mtime);
        let mut staged_root = self.root.clone();
        Self::parent_push(&mut staged_root, &mut walk, &fresh)?;
        self.save_chain(staged_root, &mut walk)
    }

    /// Create regular-file entries at each destination sharing the bytes of
    /// an existing source file. Destinations are grouped by parent directory
    /// so each affected directory is written once for the whole batch.
    pub fn clone_files(&mut self, entries: &[(Vec<u8>, Vec<u8>)]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut sources: BTreeMap<Vec<u8>, (Score, u64)> = BTreeMap::new();
        let mut seen_destination: BTreeSet<Vec<Vec<u8>>> = BTreeSet::new();
        let mut groups: BTreeMap<Vec<Vec<u8>>, Vec<(Vec<u8>, Score, u64)>> = BTreeMap::new();
        for (source, destination) in entries {
            let source_parts = components(source)?;
            let source_entry = if let Some(entry) = sources.get(source) {
                *entry
            } else {
                let entry = self.walk(&source_parts)?.entry.ok_or(FossilError::NotFound)?;
                if entry.kind != KIND_FILE {
                    return Err(FossilError::IsDir);
                }
                let value = (entry.score, entry.size);
                sources.insert(source.clone(), value);
                value
            };
            let destination_parts = components(destination)?;
            if destination_parts.is_empty() {
                return Err(FossilError::Exists);
            }
            let destination_key: Vec<Vec<u8>> =
                destination_parts.iter().map(|part| part.to_vec()).collect();
            if !seen_destination.insert(destination_key) {
                return Err(FossilError::Exists);
            }
            let parent_parts = &destination_parts[..destination_parts.len() - 1];
            let parent_entry = self.walk(parent_parts)?.entry.ok_or(FossilError::NotFound)?;
            if parent_entry.kind != KIND_DIR {
                return Err(FossilError::NotDir);
            }
            if self.walk(&destination_parts)?.entry.is_some() {
                return Err(FossilError::Exists);
            }
            let name = destination_parts[destination_parts.len() - 1].to_vec();
            let parent_key: Vec<Vec<u8>> =
                parent_parts.iter().map(|part| part.to_vec()).collect();
            groups.entry(parent_key).or_default().push((name, source_entry.0, source_entry.1));
        }
        for (parent_parts, files) in groups {
            let mut staged_root = self.root.clone();
            if parent_parts.is_empty() {
                for (name, score, size) in files {
                    staged_root.dir.push(&DirEntry::file(name, score, size, self.mtime))?;
                }
                save_loaded(&mut self.store, &mut staged_root)?;
                self.store.set_user_root(&staged_root.score)?;
                self.root = staged_root;
                continue;
            }
            let parent_refs: Vec<&[u8]> = parent_parts.iter().map(Vec::as_slice).collect();
            let mut walk = self.walk(&parent_refs)?;
            let entry = walk.entry.clone().ok_or(FossilError::NotFound)?;
            if entry.kind != KIND_DIR {
                return Err(FossilError::NotDir);
            }
            let mut loaded = Loaded {
                dir: self.load_dir(&entry)?,
                score: entry.score,
                size: entry.size,
            };
            for (name, score, size) in files {
                loaded.dir.push(&DirEntry::file(name, score, size, self.mtime))?;
            }
            let parent_name = parent_parts.last().expect("non-empty parent").clone();
            walk.chain.push(loaded);
            walk.names.push(parent_name);
            self.save_chain(staged_root, &mut walk)?;
        }
        Ok(())
    }

    /// Atomically truncate an existing regular file at `path` to zero bytes.
    pub fn truncate_to_zero(&mut self, path: &[u8]) -> Result<()> {
        let parts = components(path)?;
        if parts.is_empty() {
            return Err(FossilError::IsDir);
        }
        let mut walk = self.walk(&parts)?;
        let entry = walk.entry.clone().ok_or(FossilError::NotFound)?;
        if entry.kind != KIND_FILE {
            return Err(FossilError::IsDir);
        }
        let fresh = DirEntry::file(parts[parts.len() - 1].to_vec(), ZERO_SCORE, 0, self.mtime);
        let mut staged_root = self.root.clone();
        Self::parent_push(&mut staged_root, &mut walk, &fresh)?;
        self.save_chain(staged_root, &mut walk)
    }

    /// Read at `offset` from an existing file; returns the bytes read.
    pub fn read(&mut self, path: &[u8], offset: u64, buf: &mut [u8]) -> Result<usize> {
        let parts = components(path)?;
        if parts.is_empty() {
            return Err(FossilError::IsDir);
        }
        let walk = self.walk(&parts)?;
        let entry = walk.entry.ok_or(FossilError::NotFound)?;
        if entry.kind != KIND_FILE {
            return Err(FossilError::IsDir);
        }
        tree::read(&self.store, &mut self.cache, &entry.score, entry.size, offset, buf)
    }

    /// The entry at `path`, or [`FossilError::NotFound`].
    pub fn lookup(&mut self, path: &[u8]) -> Result<DirEntry> {
        let parts = components(path)?;
        let walk = self.walk(&parts)?;
        walk.entry.ok_or(FossilError::NotFound)
    }

    /// Call `f` for every live entry of the directory at `path`; returns how
    /// many entries were listed.
    pub fn list<F: FnMut(&DirEntry)>(&mut self, path: &[u8], mut f: F) -> Result<usize> {
        let parts = components(path)?;
        let walk = self.walk(&parts)?;
        let entry = walk.entry.ok_or(FossilError::NotFound)?;
        if entry.kind != KIND_DIR {
            return Err(FossilError::NotDir);
        }
        let mut count = 0;
        if parts.is_empty() {
            self.root.dir.list(|entry| {
                f(entry);
                count += 1;
            });
        } else {
            let child = self.load_dir(&entry)?;
            child.list(|entry| {
                f(entry);
                count += 1;
            });
        }
        Ok(count)
    }

    /// Rename `from` to `to`: the new record is appended and saved before the
    /// source is tombstoned, so a crash between leaves both names live.
    pub fn rename(&mut self, from: &[u8], to: &[u8]) -> Result<()> {
        let from_parts = components(from)?;
        let to_parts = components(to)?;
        if from_parts.is_empty() || to_parts.is_empty() {
            return Err(FossilError::Exists);
        }
        let from_walk = self.walk(&from_parts)?;
        let from_entry = from_walk.entry.clone().ok_or(FossilError::NotFound)?;
        if from_entry.kind == KIND_DIR
            && to_parts.len() > from_parts.len()
            && to_parts[..from_parts.len()] == from_parts[..]
        {
            return Err(FossilError::Corrupt("a directory cannot be renamed into itself"));
        }
        let mut to_walk = self.walk(&to_parts)?;
        if to_walk.entry.is_some() {
            return Err(FossilError::Exists);
        }
        let moved = DirEntry {
            kind: from_entry.kind,
            name: to_parts[to_parts.len() - 1].to_vec(),
            score: from_entry.score,
            size: from_entry.size,
            mtime: self.mtime,
        };
        let mut staged_to_root = self.root.clone();
        Self::parent_push(&mut staged_to_root, &mut to_walk, &moved)?;
        self.save_chain(staged_to_root, &mut to_walk)?;

        // Reload the source after the target's save: the two may share a
        // directory, and the fresh copy carries the new record.
        let mut from_walk = self.walk(&from_parts)?;
        if from_walk.entry.is_none() {
            return Err(FossilError::NotFound);
        }
        let mut staged_from_root = self.root.clone();
        if !Self::parent_tombstone(&mut staged_from_root, &mut from_walk, from_parts[from_parts.len() - 1]) {
            return Err(FossilError::NotFound);
        }
        self.save_chain(staged_from_root, &mut from_walk)
    }

    /// Remove the entry at `path`; a non-empty directory is
    /// [`FossilError::NotEmpty`].
    pub fn remove(&mut self, path: &[u8]) -> Result<()> {
        let parts = components(path)?;
        if parts.is_empty() {
            return Err(FossilError::IsDir);
        }
        let mut walk = self.walk(&parts)?;
        let entry = walk.entry.clone().ok_or(FossilError::NotFound)?;
        if entry.kind == KIND_DIR {
            let child = self.load_dir(&entry)?;
            if !child.is_empty() {
                return Err(FossilError::NotEmpty);
            }
        }
        let mut staged_root = self.root.clone();
        if !Self::parent_tombstone(&mut staged_root, &mut walk, parts[parts.len() - 1]) {
            return Err(FossilError::NotFound);
        }
        self.save_chain(staged_root, &mut walk)
    }

    /// Walk `parts` from the root, loading each intermediate directory.
    fn walk(&mut self, parts: &[&[u8]]) -> Result<Walk> {
        let mut chain: Vec<Loaded> = Vec::new();
        let mut names: Vec<Vec<u8>> = Vec::new();
        if parts.is_empty() {
            return Ok(Walk { chain, names, entry: Some(self.root_entry()) });
        }
        let mut slot: Option<usize> = None;
        for (index, part) in parts.iter().enumerate() {
            let found = match slot {
                None => self.root.dir.lookup(part),
                Some(at) => chain[at].dir.lookup(part),
            };
            if index + 1 == parts.len() {
                return Ok(Walk { chain, names, entry: found });
            }
            let entry = found.ok_or(FossilError::NotFound)?;
            if entry.kind != KIND_DIR {
                return Err(FossilError::NotDir);
            }
            let dir = self.load_dir(&entry)?;
            chain.push(Loaded { dir, score: entry.score, size: entry.size });
            names.push(part.to_vec());
            slot = Some(chain.len() - 1);
        }
        unreachable!("a non-empty path returns at its last component")
    }

    /// The root's entry, for a lookup of `/`.
    fn root_entry(&self) -> DirEntry {
        DirEntry::dir(Vec::new(), self.root.score, self.root.size, self.mtime)
    }

    /// Read and parse the directory an entry names.
    fn load_dir(&mut self, entry: &DirEntry) -> Result<Dir> {
        read_dir(&self.store, &mut self.cache, &entry.score, entry.size)
    }

    /// Append `entry` to the walk's target parent.
    fn parent_push(root: &mut Loaded, walk: &mut Walk, entry: &DirEntry) -> Result<()> {
        match walk.chain.last_mut() {
            Some(parent) => parent.dir.push(entry),
            None => root.dir.push(entry),
        }
    }

    /// Tombstone `name` in the walk's target parent.
    fn parent_tombstone(root: &mut Loaded, walk: &mut Walk, name: &[u8]) -> bool {
        match walk.chain.last_mut() {
            Some(parent) => parent.dir.tombstone(name),
            None => root.dir.tombstone(name),
        }
    }

    /// Save the target parent and every directory above it, then the root,
    /// committing `staged_root` to `self.root` only after `set_user_root` succeeds.
    fn save_chain(&mut self, mut staged_root: Loaded, walk: &mut Walk) -> Result<()> {
        if let Some(last) = walk.chain.len().checked_sub(1) {
            save_loaded(&mut self.store, &mut walk.chain[last])?;
            for index in (0..=last).rev() {
                let score = walk.chain[index].score;
                let size = walk.chain[index].size;
                let entry = DirEntry::dir(walk.names[index].clone(), score, size, self.mtime);
                if index == 0 {
                    staged_root.dir.push(&entry)?;
                    save_loaded(&mut self.store, &mut staged_root)?;
                } else {
                    walk.chain[index - 1].dir.push(&entry)?;
                    save_loaded(&mut self.store, &mut walk.chain[index - 1])?;
                }
            }
        } else {
            save_loaded(&mut self.store, &mut staged_root)?;
        }
        self.store.set_user_root(&staged_root.score)?;
        self.root = staged_root;
        Ok(())
    }
}

/// A read-only view of the tree as of one committed root.
pub struct SnapshotView<'a, D: BlockDevice, S: TphtStore<WORDS>> {
    fs: &'a Fs<D, S>,
    root: Score,
    size: u64,
}

impl<D: BlockDevice, S: TphtStore<WORDS>> SnapshotView<'_, D, S> {
    /// The view's root score.
    pub fn root(&self) -> Score {
        self.root
    }

    /// A snapshot view refuses every mutation.
    pub fn write(&self, _path: &[u8], _offset: u64, _data: &[u8]) -> Result<()> {
        Err(FossilError::ReadOnly)
    }

    /// A snapshot view refuses every mutation.
    pub fn create(&self, _path: &[u8]) -> Result<DirEntry> {
        Err(FossilError::ReadOnly)
    }

    /// A snapshot view refuses every mutation.
    pub fn mkdir(&self, _path: &[u8]) -> Result<DirEntry> {
        Err(FossilError::ReadOnly)
    }

    /// A snapshot view refuses every mutation.
    pub fn rename(&self, _from: &[u8], _to: &[u8]) -> Result<()> {
        Err(FossilError::ReadOnly)
    }

    /// A snapshot view refuses every mutation.
    pub fn remove(&self, _path: &[u8]) -> Result<()> {
        Err(FossilError::ReadOnly)
    }

    /// Read at `offset` from a file in the snapshot; returns the bytes read.
    pub fn read(&self, path: &[u8], offset: u64, buf: &mut [u8]) -> Result<usize> {
        let parts = components(path)?;
        if parts.is_empty() {
            return Err(FossilError::IsDir);
        }
        let entry =
            walk_at(&self.fs.store, self.root, self.size, &parts)?.ok_or(FossilError::NotFound)?;
        if entry.kind != KIND_FILE {
            return Err(FossilError::IsDir);
        }
        let mut cache = BlockCache::new(0);
        tree::read(&self.fs.store, &mut cache, &entry.score, entry.size, offset, buf)
    }

    /// The entry at `path` in the snapshot, or [`FossilError::NotFound`].
    pub fn lookup(&self, path: &[u8]) -> Result<DirEntry> {
        let parts = components(path)?;
        walk_at(&self.fs.store, self.root, self.size, &parts)?.ok_or(FossilError::NotFound)
    }

    /// Call `f` for every live entry of the snapshot's directory at `path`.
    pub fn list<F: FnMut(&DirEntry)>(&self, path: &[u8], mut f: F) -> Result<usize> {
        let parts = components(path)?;
        let entry =
            walk_at(&self.fs.store, self.root, self.size, &parts)?.ok_or(FossilError::NotFound)?;
        if entry.kind != KIND_DIR {
            return Err(FossilError::NotDir);
        }
        let mut cache = BlockCache::new(0);
        let dir = read_dir(&self.fs.store, &mut cache, &entry.score, entry.size)?;
        let mut count = 0;
        dir.list(|entry| {
            f(entry);
            count += 1;
        });
        Ok(count)
    }
}

/// Resolve `parts` against `root` without touching the live tree.
fn walk_at<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    root: Score,
    size: u64,
    parts: &[&[u8]],
) -> Result<Option<DirEntry>> {
    if parts.is_empty() {
        return Ok(Some(DirEntry::dir(Vec::new(), root, size, 0)));
    }
    let mut cache = BlockCache::new(0);
    let mut dir = read_dir(store, &mut cache, &root, size)?;
    for (index, part) in parts.iter().enumerate() {
        let found = dir.lookup(part);
        if index + 1 == parts.len() {
            return Ok(found);
        }
        let entry = found.ok_or(FossilError::NotFound)?;
        if entry.kind != KIND_DIR {
            return Err(FossilError::NotDir);
        }
        dir = read_dir(store, &mut cache, &entry.score, entry.size)?;
    }
    unreachable!("a non-empty path returns at its last component")
}

/// Read and parse a directory file.
fn read_dir<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    cache: &mut BlockCache,
    score: &Score,
    size: u64,
) -> Result<Dir> {
    if size < DIR_HEADER_SIZE as u64 || *score == ZERO_SCORE {
        return Err(FossilError::Corrupt("a directory entry's size"));
    }
    if discover_root_size(store, cache, score)? != size {
        return Err(FossilError::Corrupt("a directory entry's size"));
    }
    let bytes = read_exact(store, cache, score, size)?;
    Dir::from_bytes(bytes)
}

/// Split a path on `/`, skipping empty components; a path over [`PATHMAX`]
/// is [`FossilError::NameTooLong`].
fn components(path: &[u8]) -> Result<Vec<&[u8]>> {
    if path.len() > PATHMAX {
        return Err(FossilError::NameTooLong);
    }
    let mut parts = Vec::new();
    for part in path.split(|&byte| byte == b'/') {
        if !part.is_empty() {
            parts.push(part);
        }
    }
    Ok(parts)
}

/// Save one loaded directory: a single fresh block when it fits, otherwise
/// the header's length if it moved, then the dirty range, or a fresh tree when
/// compaction shrank the file.
fn save_loaded<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &mut VentiStore<D, S>,
    loaded: &mut Loaded,
) -> Result<()> {
    let dirty = loaded.dir.dirty_from();
    let len = loaded.dir.len() as u64;
    if len == loaded.size && !loaded.dir.header_dirty() && (dirty as u64) >= len {
        return Ok(());
    }
    if len <= venti::tag::BLOCK_SIZE as u64 || len < loaded.size {
        let (score, size) = tree::build(store, loaded.dir.bytes())?;
        loaded.score = score;
        loaded.size = size;
        loaded.dir.mark_saved();
        return Ok(());
    }
    let mut cur_score = loaded.score;
    let mut cur_size = loaded.size;
    if loaded.dir.header_dirty() {
        let size_bytes = len.to_le_bytes();
        let (score, new_size) = tree::write(store, &cur_score, cur_size, 8, &size_bytes)?;
        cur_score = score;
        cur_size = new_size;
    }
    let start = dirty.max(DIR_HEADER_SIZE);
    if (start as u64) < len {
        let tail = &loaded.dir.bytes()[start..];
        let (score, _) = tree::write(store, &cur_score, cur_size, start as u64, tail)?;
        cur_score = score;
    }
    loaded.score = cur_score;
    loaded.size = len;
    loaded.dir.mark_saved();
    Ok(())
}

/// Read `size` bytes of a file through the cache.
fn read_exact<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    cache: &mut BlockCache,
    score: &Score,
    size: u64,
) -> Result<Vec<u8>> {
    let size_usize = usize::try_from(size).map_err(|_| FossilError::TooLarge)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size_usize).map_err(|_| FossilError::TooLarge)?;
    bytes.resize(size_usize, 0);
    let read = tree::read(store, cache, score, size, 0, &mut bytes)?;
    if read != size_usize {
        return Err(FossilError::Corrupt("a directory file is shorter than its size"));
    }
    Ok(bytes)
}

/// The directory file's byte length, read from the header in its first data
/// block.  `user_root` names only the score, so the 16-byte header carries
/// the length itself.
fn discover_root_size<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    cache: &mut BlockCache,
    root: &Score,
) -> Result<u64> {
    if *root == ZERO_SCORE {
        return Err(FossilError::Corrupt("a directory root has no first block"));
    }
    let mut score = *root;
    for steps in 0..=tree::MAX_DEPTH {
        let (kind, block) = tree::block(store, cache, &score)?;
        match kind {
            BlockType::Data => {
                if block.len() < DIR_HEADER_SIZE
                    || block[..6] != DIR_MAGIC[..]
                    || block[6] != DIR_VERSION
                {
                    return Err(FossilError::Corrupt("directory header"));
                }
                let size = u64::from_le_bytes(block[8..16].try_into().expect("eight bytes"));
                if size < DIR_HEADER_SIZE as u64 {
                    return Err(FossilError::Corrupt("a directory header's size"));
                }
                if tree::depth_for(tree::blocks_for(size)) as usize != steps {
                    return Err(FossilError::Corrupt("directory size does not match tree depth"));
                }
                return Ok(size);
            }
            BlockType::Pointer => {
                if steps == tree::MAX_DEPTH {
                    return Err(FossilError::Corrupt("a directory root is deeper than the tree"));
                }
                if block.len() != venti::tag::BLOCK_SIZE {
                    return Err(FossilError::Corrupt("a directory pointer block is not 64 KiB"));
                }
                score.copy_from_slice(&block[..32]);
                if score == ZERO_SCORE {
                    return Err(FossilError::Corrupt("a directory root has no first block"));
                }
            }
            _ => return Err(FossilError::Corrupt("invalid block type in directory tree")),
        }
    }
    Err(FossilError::Corrupt("a directory root is deeper than the tree"))
}
