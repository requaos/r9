//! The 9P2000 handler bridging onto `fossil::Fs`.
//!
//! A fid carries its absolute path and the principal its connection
//! attached as.  Every request that touches the tree goes through Fossil's
//! `*_as` methods (or its enforcer directly for WALK), so a loaded
//! `R9RBAC\0\0` policy is obeyed on every operation.  An open file keeps
//! Fossil's [`OpenHandle`], which revalidates against the active policy on
//! the next read or write: `rbac-reload` demotes an already-attached
//! session without a reconnect.
//!
//! `/adm/ctl` (or `--ctl`) is synthetic: it exists beside the store's tree,
//! its parent directory is synthesized on the walk and in listings, and
//! writes to it run the daemon's control commands.  A read returns the last
//! command's output.
//!
//! Directory reads are the `stat(5)` records of the directory's live
//! entries, concatenated; the loop's `diroffset` is the byte cursor.  A
//! record carrying a 16 KiB name is written whole by [`Stat::to_vec`] as
//! long as the negotiated msize leaves room for one `Rread` of it.

use std::time::{SystemTime, UNIX_EPOCH};

use ds::tpht::store::TphtStore;
use fossil::FossilError;
use fossil::dir::{DirEntry, KIND_DIR};
use fossil::fs::{Fs, FsOptions};
use fossil::rbac::{OpenHandle, RbacCaller, RbacEnforcer, canonical_path};
use r9_9p::{
    DMDIR, Fid, Handler, ORDWR, OREAD, OWRITE, Qid, Result, Stat, VolatilityClass,
};
use crypto::identity::{CertificateRef, Uid};
use ds::idset64::IdSet64;
use r9_rbac::PermMask;
use venti::blockdev::BlockDevice;
use venti::compress::CompressLevel;
use venti::gc::SweepMode;
use venti::index::WORDS;

use crate::policy;

/// The default synthetic control file.
pub const DEFAULT_CTL: &[u8] = b"/adm/ctl";

/// The synthetic read-only snapshot namespace: `/snap/<name>/...`.
pub const SNAPSHOT_DIR: &[u8] = b"/snap";

/// Split `/snap/<name>[/<rest>]` into its snapshot name and relative path.
fn snapshot_parts(path: &[u8]) -> Option<(&[u8], &[u8])> {
    let rest = path.strip_prefix(SNAPSHOT_DIR)?.strip_prefix(b"/")?;
    if rest.is_empty() {
        return None;
    }
    match rest.iter().position(|byte| *byte == b'/') {
        Some(at) => {
            let name = &rest[..at];
            (!name.is_empty()).then_some((name, &rest[at + 1..]))
        }
        None => Some((rest, &b""[..])),
    }
}

fn is_snapshot_namespace(path: &[u8]) -> bool {
    path == SNAPSHOT_DIR
}

fn is_snapshot_area(path: &[u8]) -> bool {
    is_snapshot_namespace(path) || snapshot_parts(path).is_some()
}

/// Where a directory record keeps the permission bits, matching mkfossil.
const MODE_SHIFT: u32 = 52;
const MTIME_MASK: u64 = (1u64 << MODE_SHIFT) - 1;

fn decode_mode(packed: u64) -> u32 {
    ((packed >> MODE_SHIFT) as u32) & 0o777
}

fn pack_meta(mode: u32, mtime: u32) -> u64 {
    (((mode & 0o777) as u64) << MODE_SHIFT) | (mtime as u64 & MTIME_MASK)
}

/// What a fid carries for this handler.
#[derive(Clone)]
pub struct FidState {
    /// The absolute path the fid stands on, canonical (`/` or `/a/b`).
    pub path: Vec<u8>,
    /// The connection's principal, fixed at attach.
    pub principal: RbacCaller,
    /// The open handle, for a regular file or directory.
    pub open: Option<OpenHandle>,
    /// Writes to a freshly created file are coalesced until it is closed:
    /// one 9P write per chunk would otherwise rewrite the whole 64 KiB
    /// Fossil block and every ancestor directory on every 4 KiB write.
    pub pending: Option<Vec<u8>>,
}

impl FidState {
    fn new(path: Vec<u8>, principal: RbacCaller) -> FidState {
        FidState { path, principal, open: None, pending: None }
    }
}

/// The peer a sealed 9P2000.aead connection proved through factotum.
///
/// The attach name is checked against this canonical grant, and every fid's
/// RBAC principal comes from the authenticated credential rather than the
/// wire name.
#[derive(Clone)]
pub struct AuthenticatedPeer {
    pub uid: Uid,
    pub granted_groups: IdSet64,
    pub leaf: CertificateRef,
    pub uname: String,
}

impl AuthenticatedPeer {
    /// The RBAC principal this grant stands for.
    pub fn principal(&self) -> RbacCaller {
        RbacCaller::native_with_groups(self.uid, self.granted_groups.clone())
    }
}

fn authenticated_principal(uname: &[u8], peer: &AuthenticatedPeer) -> Result<RbacCaller> {
    if uname.is_empty() {
        return Err("permission denied".to_string());
    }
    let text = std::str::from_utf8(uname).map_err(|_| "permission denied".to_string())?;
    let named = !peer.uname.is_empty() && text == peer.uname;
    if !named {
        match principal_for(uname) {
            RbacCaller::User { provider_slot: 0, uid, .. } if uid == peer.uid => {}
            _ => return Err("permission denied".to_string()),
        }
    }
    Ok(peer.principal())
}

/// The daemon's counters for one connection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub attaches: u64,
    pub walks: u64,
    pub opens: u64,
    pub creates: u64,
    pub reads: u64,
    pub writes: u64,
    pub removes: u64,
    pub stats: u64,
    pub wstats: u64,
    pub snaps: u64,
    pub gcs: u64,
    pub reloads: u64,
    pub denied: u64,
}

/// A 9P server over one Fossil filesystem.
pub struct FossilHandler<D: BlockDevice, S: TphtStore<WORDS>> {
    fs: Option<Fs<D, S>>,
    options: FsOptions,
    ctl: Vec<u8>,
    ctl_output: Vec<u8>,
    connection: Option<RbacCaller>,
    authenticated: Option<AuthenticatedPeer>,
    trust_key: Option<[u8; 32]>,
    stats: Stats,
    pending_clones: Vec<(Vec<u8>, Vec<u8>)>,
}

impl<D: BlockDevice, S: TphtStore<WORDS>> FossilHandler<D, S> {
    /// Serve `fs`, with `options` kept for the reopen a GC performs.
    pub fn new(
        fs: Fs<D, S>,
        options: FsOptions,
        ctl: Vec<u8>,
        trust_key: Option<[u8; 32]>,
    ) -> FossilHandler<D, S> {
        let ctl = canonical_path(&ctl);
        FossilHandler {
            fs: Some(fs),
            options,
            ctl,
            ctl_output: b"snap [name]\ngc\nrbac-reload <path>\nstats\n".to_vec(),
            connection: None,
            authenticated: None,
            trust_key,
            stats: Stats::default(),
            pending_clones: Vec::new(),
        }
    }

    /// Bind the authenticated canonical grant this connection speaks for.
    pub fn with_authenticated_peer(mut self, peer: AuthenticatedPeer) -> Self {
        self.authenticated = Some(peer);
        self
    }

    /// The authenticated peer grant, when this handler is bound to one.
    pub fn authenticated_peer(&self) -> Option<&AuthenticatedPeer> {
        self.authenticated.as_ref()
    }

    /// The filesystem, for a caller's report or test.
    pub fn fs(&self) -> Option<&Fs<D, S>> {
        self.fs.as_ref()
    }

    /// The filesystem, consumed at the end of a conversation.
    pub fn into_fs(mut self) -> Option<Fs<D, S>> {
        self.fs.take()
    }

    /// The counters as they stand.
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// The last control command's output.
    pub fn ctl_output(&self) -> &[u8] {
        &self.ctl_output
    }

    /// The control file's path.
    pub fn ctl_path(&self) -> &[u8] {
        &self.ctl
    }

    /// Install a verified policy now; an open handle fails closed on its
    /// next operation because its generation no longer matches.
    pub fn reload_policy(&mut self, policy: fossil::rbac::CompiledPolicy) -> Result<u64, String> {
        let fs = self.fs.as_mut().ok_or("filesystem unavailable")?;
        let generation = match fs.rbac_policy() {
            Some(_) => fs.install_rbac_policy(policy).map_err(words)?,
            None => {
                fs.attach_rbac_enforcer(RbacEnforcer::new(policy));
                fs.rbac_policy_gen().ok_or("no policy attached")?
            }
        };
        self.stats.reloads += 1;
        Ok(generation)
    }

    /// Load a signed policy from `path` and install it.
    pub fn reload_policy_file(&mut self, path: &str) -> Result<u64, String> {
        let policy = policy::load_policy(path, self.trust_key)?;
        self.reload_policy(policy)
    }

    fn fs_ref(&self) -> Result<&Fs<D, S>> {
        self.fs.as_ref().ok_or_else(|| "filesystem unavailable".to_string())
    }

    fn fs_mut(&mut self) -> Result<&mut Fs<D, S>> {
        self.fs.as_mut().ok_or_else(|| "filesystem unavailable".to_string())
    }

    fn flush_pending(&mut self, fid: &mut Fid<FidState>) -> Result<()> {
        let bytes = match fid.aux.as_mut().and_then(|aux| aux.pending.take()) {
            Some(bytes) => bytes,
            None => return Ok(()),
        };
        if bytes.is_empty() {
            return Ok(());
        }
        let outcome: std::result::Result<fossil::Result<()>, String> = match fid.aux.as_mut() {
            None => Err("unknown fid".to_string()),
            Some(aux) => match aux.open.as_mut() {
                None => Err("file is not open".to_string()),
                Some(handle) => match self.fs_mut() {
                    Ok(fs) => Ok(fs.write_open_as(handle, 0, &bytes)),
                    Err(words) => Err(words),
                },
            },
        };
        match outcome {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => {
                if let Some(aux) = fid.aux.as_mut() {
                    aux.pending = Some(bytes);
                }
                self.stats.denied += u64::from(error == FossilError::PermissionDenied);
                Err(words(error))
            }
            Err(words) => {
                if let Some(aux) = fid.aux.as_mut() {
                    aux.pending = Some(bytes);
                }
                Err(words)
            }
        }
    }

    fn authorize(&mut self, caller: RbacCaller, path: &[u8], need: PermMask) -> Result<()> {
        let outcome = match self.fs_ref()?.rbac() {
            Some(enforcer) => enforcer.check(&caller, path, need),
            None => Ok(()),
        };
        match outcome {
            Ok(()) => Ok(()),
            Err(error) => {
                self.stats.denied += 1;
                Err(words(error))
            }
        }
    }

    /// Stamp the next record Fossil writes with the current second and mode.
    fn touch_mode(&mut self, mode: u32) {
        if let Some(fs) = self.fs.as_mut() {
            fs.set_mtime(pack_meta(mode, now_epoch() as u32));
        }
    }

    fn touch(&mut self) {
        self.touch_mode(0o755);
    }

    fn mode_of(&mut self, path: &[u8], default: u32) -> u32 {
        let stored = self.fs_mut().ok().and_then(|fs| fs.lookup(fs_path(path)).ok());
        match stored.map(|entry| decode_mode(entry.mtime)) {
            Some(mode) if mode != 0 => mode,
            _ => default,
        }
    }

    fn is_ctl(&self, path: &[u8]) -> bool {
        path == self.ctl
    }

    /// A synthesized directory other than the store's root.
    fn is_synthetic_dir(&self, path: &[u8]) -> bool {
        path != b"/" && self.is_ctl_ancestor(path)
    }

    /// Whether `path` is an ancestor of the control file: the root, the
    /// control file's parent, and anything between.
    fn is_ctl_ancestor(&self, path: &[u8]) -> bool {
        if path == b"/" {
            return true;
        }
        path.len() < self.ctl.len()
            && self.ctl.starts_with(path)
            && self.ctl.get(path.len()) == Some(&b'/')
    }

    /// The next component of the control path below `dir`, and whether it
    /// is the control file itself.
    fn ctl_child(&self, dir: &[u8]) -> Option<(Vec<u8>, bool)> {
        let rest = if dir == b"/" {
            self.ctl.get(1..)?
        } else if self.ctl.starts_with(dir) && self.ctl.get(dir.len()) == Some(&b'/') {
            self.ctl.get(dir.len() + 1..)?
        } else {
            return None;
        };
        if rest.is_empty() {
            return None;
        }
        let mut parts = rest.splitn(2, |byte| *byte == b'/');
        let name = parts.next()?.to_vec();
        let last = parts.next().is_none();
        Some((name, last))
    }

    fn authorize_walk(&mut self, caller: &RbacCaller, path: &[u8]) -> Result<()> {
        self.authorize(caller.clone(), path, PermMask::WALK)
    }

    fn qid_of(&self, path: &[u8], entry: Option<&DirEntry>) -> Qid {
        match entry {
            Some(entry) => qid_for(path, entry.kind == KIND_DIR, entry.size, entry.mtime),
            None => {
                let dir = self.is_ctl_ancestor(path);
                qid_for(path, dir, 0, 0)
            }
        }
    }

    fn stat_of_entry(&self, path: &[u8], entry: &DirEntry, uid: &[u8]) -> Stat {
        let name = if path == b"/" { b"/".to_vec() } else { last_name(path) };
        let stored = decode_mode(entry.mtime);
        let low = if stored == 0 { if entry.kind == KIND_DIR { 0o755 } else { 0o644 } } else { stored };
        let mode = if entry.kind == KIND_DIR { DMDIR | low } else { low };
        Stat {
            qid: qid_for(path, entry.kind == KIND_DIR, entry.size, entry.mtime),
            mode,
            atime: entry.mtime as u32,
            mtime: entry.mtime as u32,
            length: i64::try_from(entry.size).unwrap_or(i64::MAX),
            name,
            uid: uid.to_vec(),
            gid: b"r9".to_vec(),
            muid: uid.to_vec(),
            ..Stat::default()
        }
    }

    fn stat_of_ctl(&self, uid: &[u8]) -> Stat {
        Stat {
            qid: qid_for(&self.ctl, false, 0, 0),
            mode: 0o666,
            atime: 0,
            mtime: 0,
            length: self.ctl_output.len() as i64,
            name: last_name(&self.ctl),
            uid: uid.to_vec(),
            gid: b"r9".to_vec(),
            muid: uid.to_vec(),
            ..Stat::default()
        }
    }

    fn stat_of_ctl_dir(&self, path: &[u8], uid: &[u8]) -> Stat {
        Stat {
            qid: qid_for(path, true, 0, 0),
            mode: DMDIR | 0o555,
            length: 0,
            name: last_name(path),
            uid: uid.to_vec(),
            gid: b"r9".to_vec(),
            muid: uid.to_vec(),
            ..Stat::default()
        }
    }

    fn stat_of_ctl_child(&self, dir: &[u8], name: &[u8], file: bool, uid: &[u8]) -> Stat {
        let path = join_path(dir, name);
        let length = if file { self.ctl_output.len() as u64 } else { 0 };
        Stat {
            qid: qid_for(&path, !file, 0, 0),
            mode: if file { 0o666 } else { DMDIR | 0o555 },
            length: length as i64,
            name: name.to_vec(),
            uid: uid.to_vec(),
            gid: b"r9".to_vec(),
            muid: uid.to_vec(),
            ..Stat::default()
        }
    }

    fn stat_of_snapshot_namespace(&self, uid: &[u8]) -> Stat {
        let count = self
            .fs_ref()
            .ok()
            .and_then(|fs| fs.snapshots().ok())
            .map(|rows| rows.len() as i64)
            .unwrap_or(0);
        Stat {
            qid: qid_for(SNAPSHOT_DIR, true, 0, 0),
            mode: DMDIR | 0o555,
            atime: 0,
            mtime: 0,
            length: count,
            name: b"snap".to_vec(),
            uid: uid.to_vec(),
            gid: b"r9".to_vec(),
            muid: uid.to_vec(),
            ..Stat::default()
        }
    }

    fn snapshot_root(&self, name: &[u8]) -> Result<[u8; 32]> {
        let fs = self.fs_ref()?;
        let rows = fs.snapshots().map_err(words)?;
        rows.iter()
            .rev()
            .find(|row| row.name == name)
            .map(|row| row.root)
            .ok_or_else(|| "file does not exist".to_string())
    }

    fn snapshot_lookup(&self, path: &[u8]) -> Result<DirEntry> {
        let (name, rel) = snapshot_parts(path).ok_or_else(|| "file does not exist".to_string())?;
        let root = self.snapshot_root(name)?;
        let fs = self.fs_ref()?;
        let view = fs.at(root).map_err(words)?;
        view.lookup(rel).map_err(words)
    }

    fn snapshot_entries(&self, path: &[u8]) -> Result<Vec<DirEntry>> {
        if is_snapshot_namespace(path) {
            let fs = self.fs_ref()?;
            let rows = fs.snapshots().map_err(words)?;
            return Ok(rows
                .into_iter()
                .rev()
                .map(|row| DirEntry::dir(row.name, row.root, 0, row.epoch))
                .collect());
        }
        let (name, rel) = snapshot_parts(path).ok_or_else(|| "file does not exist".to_string())?;
        let root = self.snapshot_root(name)?;
        let fs = self.fs_ref()?;
        let view = fs.at(root).map_err(words)?;
        let mut entries = Vec::new();
        view.list(rel, |entry| entries.push(entry.clone())).map_err(words)?;
        Ok(entries)
    }

    fn snapshot_qid(&self, path: &[u8]) -> Result<Qid> {
        if is_snapshot_namespace(path) {
            return Ok(qid_for(path, true, 0, 0));
        }
        let entry = self.snapshot_lookup(path)?;
        Ok(qid_for(path, entry.kind == KIND_DIR, entry.size, entry.mtime))
    }

    fn snapshot_stat(&self, path: &[u8], uid: &[u8]) -> Result<Stat> {
        if is_snapshot_namespace(path) {
            return Ok(self.stat_of_snapshot_namespace(uid));
        }
        let entry = self.snapshot_lookup(path)?;
        let mut stat = self.stat_of_entry(path, &entry, uid);
        stat.mode &= !0o222;
        Ok(stat)
    }

    fn snapshot_listing(&self, path: &[u8], uid: &[u8]) -> Result<Vec<u8>> {
        let entries = self.snapshot_entries(path)?;
        let mut out = Vec::new();
        for entry in &entries {
            let child = join_path(path, &entry.name);
            let stat = if is_snapshot_namespace(path) {
                Stat {
                    qid: qid_for(&child, true, 0, entry.mtime),
                    mode: DMDIR | 0o555,
                    atime: entry.mtime as u32,
                    mtime: entry.mtime as u32,
                    length: 0,
                    name: entry.name.clone(),
                    uid: uid.to_vec(),
                    gid: b"r9".to_vec(),
                    muid: uid.to_vec(),
                    ..Stat::default()
                }
            } else {
                let mut stat = self.stat_of_entry(&child, entry, uid);
                stat.mode &= !0o222;
                stat
            };
            let bytes = stat.to_vec().ok_or("a stat record the wire cannot say")?;
            out.extend_from_slice(&bytes);
        }
        Ok(out)
    }

    fn snapshot_read(&self, path: &[u8], offset: i64, buf: &mut [u8]) -> Result<usize> {
        let (name, rel) = snapshot_parts(path).ok_or_else(|| "file does not exist".to_string())?;
        let root = self.snapshot_root(name)?;
        let fs = self.fs_ref()?;
        let view = fs.at(root).map_err(words)?;
        view.read(rel, offset as u64, buf).map_err(words)
    }

    fn has_snapshots(&self) -> bool {
        self.fs_ref().ok().and_then(|fs| fs.snapshots().ok()).is_some_and(|rows| !rows.is_empty())
    }

    /// The next walk's target from `base`.
    fn walk_target(&self, base: &[u8], name: &[u8]) -> Result<Vec<u8>> {
        match name {
            b"." => Ok(base.to_vec()),
            b".." => Ok(parent_of(base)),
            b"" => Err("empty name".to_string()),
            _ => {
                if name.contains(&b'/') {
                    return Err("name contains a slash".to_string());
                }
                Ok(join_path(base, name))
            }
        }
    }

    /// One directory's `stat(5)` records, the control namespace included.
    fn listing(&mut self, fid: &Fid<FidState>) -> Result<Vec<u8>> {
        let aux = fid.aux.as_ref().ok_or("unknown fid")?;
        let path = aux.path.clone();
        let caller = aux.principal.clone();
        let uid = fid.uid.clone();
        let mut entries = Vec::new();
        if !self.is_synthetic_dir(&path) {
            let mut found = Vec::new();
            let listed = {
                let fs = self.fs_mut()?;
                fs.list_as(caller.clone(), fs_path(&path), |entry| found.push(entry.clone()))
            };
            match listed {
                Ok(_) => {}
                Err(error) => {
                    self.stats.denied += u64::from(error == FossilError::PermissionDenied);
                    return Err(words(error));
                }
            }
            for entry in &found {
                let child = join_path(&path, &entry.name);
                entries.push(self.stat_of_entry(&child, entry, &uid));
            }
        }
        if self.is_ctl_ancestor(&path) {
            self.authorize(caller, &path, PermMask::READ)?;
            if let Some((name, file)) = self.ctl_child(&path) {
                entries.push(self.stat_of_ctl_child(&path, &name, file, &uid));
            }
        }
        if path == b"/" && self.has_snapshots() {
            entries.push(self.stat_of_snapshot_namespace(&uid));
        }
        let mut out = Vec::new();
        for stat in entries {
            let bytes = stat.to_vec().ok_or("a stat record the wire cannot say")?;
            out.extend_from_slice(&bytes);
        }
        Ok(out)
    }

    fn read_file(&mut self, fid: &mut Fid<FidState>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        self.flush_pending(fid)?;
        let (path, principal) = {
            let aux = fid.aux.as_ref().ok_or("unknown fid")?;
            (aux.path.clone(), aux.principal.clone())
        };
        self.authorize(principal.clone(), &path, PermMask::READ)?;
        let outcome = {
            let aux = fid.aux.as_mut().ok_or("unknown fid")?;
            let handle = aux.open.as_mut().ok_or("file is not open")?;
            let fs = self.fs_mut()?;
            fs.read_open_as(handle, offset as u64, buf)
        };
        match outcome {
            Ok(n) => Ok(n),
            Err(error) => {
                self.stats.denied += u64::from(error == FossilError::PermissionDenied);
                Err(words(error))
            }
        }
    }

    fn run_ctl(&mut self, caller: RbacCaller, data: &[u8]) -> Result<()> {
        self.authorize(caller, &self.ctl.clone(), PermMask::WRITE)?;
        self.ctl_output.clear();
        let text = String::from_utf8_lossy(data);
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let mut parts = line.split_whitespace();
            let command = parts.next().unwrap_or("");
            match command {
                "snap" => {
                    let epoch = now_epoch();
                    let name = parts
                        .next()
                        .map(|name| name.as_bytes().to_vec())
                        .unwrap_or_else(|| format!("snap-{epoch}").into_bytes());
                    let score = match self.fs_mut()?.commit(&name, epoch, CompressLevel::Three) {
                        Ok(score) => score,
                        Err(error) => {
                            self.ctl_output.extend_from_slice(
                                format!("snap failed: {}\n", words(error)).as_bytes(),
                            );
                            return Err(words(error));
                        }
                    };
                    self.stats.snaps += 1;
                    self.ctl_output.extend_from_slice(
                        format!("snap {} {}\n", String::from_utf8_lossy(&name), hex32(&score))
                            .as_bytes(),
                    );
                }
                "gc" => {
                    let roots = self.fs_ref()?.surviving_roots().map_err(words)?;
                    let fs = self.fs.take().ok_or("filesystem unavailable")?;
                    let saved_rbac = fs.rbac().cloned();
                    let mut store = fs.into_store();
                    let report = store.sweep(&roots, SweepMode::Apply, None, fossil::gc::mark);
                    let reopened = Fs::<D, S>::from_store(store, self.options);
                    self.fs = match reopened {
                        Ok(mut fs) => {
                            if let Some(enforcer) = saved_rbac {
                                fs.attach_rbac_enforcer(enforcer);
                            }
                            Some(fs)
                        }
                        Err(error) => {
                            let text = format!("gc reopen failed: {}\n", words(error));
                            self.ctl_output.extend_from_slice(text.as_bytes());
                            return Err(text);
                        }
                    };
                    let report = match report {
                        Ok(report) => report,
                        Err(error) => {
                            let text = format!("gc failed: {error:?}\n");
                            self.ctl_output.extend_from_slice(text.as_bytes());
                            return Err(text);
                        }
                    };
                    self.stats.gcs += 1;
                    self.ctl_output.extend_from_slice(
                        format!(
                            "gc purged {} blocks in {} runs; trimmed {} calls, {} bytes, {} unsupported\n",
                            report.purged_blocks,
                            report.runs,
                            report.trim_calls,
                            report.trim_bytes,
                            report.trim_unsupported
                        )
                        .as_bytes(),
                    );
                }
                "rbac-reload" => {
                    let path = parts.next().ok_or("rbac-reload needs a path")?;
                    let result = self.reload_policy_file(path);
                    match result {
                        Ok(generation) => self.ctl_output.extend_from_slice(
                            format!("rbac-reload ok generation {generation}\n").as_bytes(),
                        ),
                        Err(error) => {
                            self.ctl_output.extend_from_slice(
                                format!("rbac-reload failed: {error}\n").as_bytes(),
                            );
                            return Err(error);
                        }
                    }
                }
                "clone" => {
                    let source = parts.next().ok_or("clone needs a source and destination")?;
                    let destination = parts.next().ok_or("clone needs a source and destination")?;
                    if parts.next().is_some() {
                        return Err("clone takes exactly two paths".to_string());
                    }
                    self.pending_clones.push((
                        source.as_bytes().to_vec(),
                        destination.as_bytes().to_vec(),
                    ));
                    self.ctl_output.extend_from_slice(b"clone queued\n");
                }
                "clone-commit" => {
                    if parts.next().is_some() {
                        return Err("clone-commit takes no arguments".to_string());
                    }
                    let pending = core::mem::take(&mut self.pending_clones);
                    self.touch_mode(0o755);
                    if let Err(error) = self.fs_mut()?.clone_files(&pending) {
                        let text = format!("clone-commit failed: {}\n", words(error));
                        self.ctl_output.extend_from_slice(text.as_bytes());
                        return Err(words(error));
                    }
                    self.stats.creates += pending.len() as u64;
                    self.ctl_output
                        .extend_from_slice(format!("clones {} ok\n", pending.len()).as_bytes());
                }
                "stats" => {
                    let text = self.stats_text();
                    self.ctl_output.extend_from_slice(text.as_bytes());
                }
                other => {
                    let text = format!("ctl: unknown command {other}\n");
                    self.ctl_output.extend_from_slice(text.as_bytes());
                    return Err(text.trim_end().to_string());
                }
            }
        }
        Ok(())
    }

    fn stats_text(&self) -> String {
        let stats = self.stats;
        let (root, snapshots, seq) = match self.fs_ref() {
            Ok(fs) => (
                hex32(&fs.root()),
                fs.snapshots().map(|rows| rows.len()).unwrap_or(0),
                fs.rbac_policy()
                    .map(|policy| policy.header.policy_seq.to_string())
                    .unwrap_or_else(|| "none".to_string()),
            ),
            Err(_) => ("-".to_string(), 0, "none".to_string()),
        };
        let index = match self.fs_ref() {
            Ok(fs) => match fs.disk_index_stats() {
                Some(disk) => format!(
                    "index=disk hits={} misses={} evictions={} overflow={} overflow_capacity={} \
                     buckets={} cache_entries={} cache_used={} cache_bytes={} replay={}\n",
                    disk.cache_hits,
                    disk.cache_misses,
                    disk.cache_evictions,
                    disk.overflow_allocated,
                    disk.overflow_capacity_entries,
                    disk.buckets,
                    disk.cache_capacity,
                    disk.cache_used,
                    disk.cache_bytes,
                    fs.replay_blocks(),
                ),
                None => format!("index=mem replay={}\n", fs.replay_blocks()),
            },
            Err(_) => "index=mem replay=0\n".to_string(),
        };
        format!(
            "root {root}\nsnapshots {snapshots}\nrbac seq {seq}\n{index}\
             attaches {} walks {} opens {} creates {} reads {} writes {} removes {} stats {} wstats {}\n\
             snaps {} gcs {} reloads {} denied {}\n",
            stats.attaches,
            stats.walks,
            stats.opens,
            stats.creates,
            stats.reads,
            stats.writes,
            stats.removes,
            stats.stats,
            stats.wstats,
            stats.snaps,
            stats.gcs,
            stats.reloads,
            stats.denied
        )
    }

    /// Truncate a regular file to zero by replacing it with an empty one.
    fn truncate_to_zero(&mut self, caller: RbacCaller, path: &[u8]) -> Result<()> {
        let entry = self.fs_mut()?.lookup(fs_path(path)).map_err(words)?;
        if entry.kind == KIND_DIR {
            return Err("wstat: cannot truncate a directory".to_string());
        }
        self.authorize(caller.clone(), path, PermMask::REMOVE.union(PermMask::CREATE))?;
        let mode = self.mode_of(path, 0o644);
        self.touch_mode(mode);
        self.fs_mut()?.remove_as(caller.clone(), fs_path(path)).map_err(words)?;
        self.fs_mut()?.create_as(caller, fs_path(path)).map_err(words)?;
        Ok(())
    }
}

impl<D: BlockDevice, S: TphtStore<WORDS>> Handler for FossilHandler<D, S> {
    type Aux = FidState;

    fn name(&self) -> &str {
        "fossilsrv"
    }

    fn attach(&mut self, fid: &mut Fid<FidState>, uname: &[u8], aname: &[u8]) -> Result<Qid> {
        let principal = match &self.authenticated {
            Some(peer) => match authenticated_principal(uname, peer) {
                Ok(principal) => principal,
                Err(error) => {
                    self.stats.denied += 1;
                    return Err(error);
                }
            },
            None => principal_for(uname),
        };
        if let Some(existing) = &self.connection
            && existing != &principal
        {
            self.stats.denied += 1;
            return Err("connection already attached as another principal".to_string());
        }
        let path = if aname.is_empty() { vec![b'/'] } else { canonical_path(aname) };
        if self.is_ctl(&path) {
            return Err("not a directory".to_string());
        }
        let qid = if is_snapshot_area(&path) {
            if !is_snapshot_namespace(&path)
                && self.snapshot_lookup(&path)?.kind != KIND_DIR
            {
                return Err("not a directory".to_string());
            }
            self.authorize_walk(&principal, &path)?;
            self.snapshot_qid(&path)?
        } else if self.is_synthetic_dir(&path) {
            self.authorize_walk(&principal, &path)?;
            self.qid_of(&path, None)
        } else {
            let entry = self.fs_mut()?.lookup(fs_path(&path)).map_err(words)?;
            if entry.kind != KIND_DIR {
                return Err("not a directory".to_string());
            }
            self.authorize_walk(&principal, &path)?;
            self.qid_of(&path, Some(&entry))
        };
        if self.connection.is_none() {
            self.connection = Some(principal.clone());
        }
        fid.aux = Some(FidState::new(path, principal));
        self.stats.attaches += 1;
        Ok(qid)
    }

    fn clone(&mut self, from: &Fid<FidState>, to: &mut Fid<FidState>) -> Result<()> {
        let aux = from.aux.as_ref().ok_or("unknown fid")?;
        to.aux = Some(FidState::new(aux.path.clone(), aux.principal.clone()));
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<FidState>, name: &[u8]) -> Result<Qid> {
        let (base, principal) = {
            let aux = fid.aux.as_ref().ok_or("unknown fid")?;
            (aux.path.clone(), aux.principal.clone())
        };
        let target = self.walk_target(&base, name)?;
        self.authorize_walk(&principal, &target)?;
        let qid = if is_snapshot_area(&target) {
            self.snapshot_qid(&target)?
        } else if self.is_ctl(&target) || self.is_synthetic_dir(&target) {
            self.qid_of(&target, None)
        } else {
            let entry = self.fs_mut()?.lookup(fs_path(&target)).map_err(words)?;
            self.qid_of(&target, Some(&entry))
        };
        if let Some(aux) = fid.aux.as_mut() {
            aux.path = target;
            aux.open = None;
        }
        self.stats.walks += 1;
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<FidState>, mode: u8) -> Result<(Qid, u32)> {
        let (path, principal) = {
            let aux = fid.aux.as_ref().ok_or("unknown fid")?;
            (aux.path.clone(), aux.principal.clone())
        };
        let truncate = mode & r9_9p::OTRUNC != 0;
        let requested = requested_perms(mode)?;
        if is_snapshot_area(&path) {
            let access = mode & 3;
            if truncate || access == OWRITE || access == ORDWR {
                return Err(FossilError::ReadOnly.to_string());
            }
            self.authorize(principal.clone(), &path, requested)?;
            let qid = self.snapshot_qid(&path)?;
            if let Some(aux) = fid.aux.as_mut() {
                aux.open = None;
            }
            self.stats.opens += 1;
            return Ok((qid, 0));
        }
        if self.is_ctl(&path) {
            if truncate {
                return Err("truncate prohibited in the control namespace".to_string());
            }
            self.authorize(principal.clone(), &path, requested)?;
            let qid = self.qid_of(&path, None);
            if let Some(aux) = fid.aux.as_mut() {
                aux.open = None;
            }
            self.stats.opens += 1;
            return Ok((qid, 0));
        }
        if self.is_synthetic_dir(&path) {
            if truncate {
                return Err("truncate prohibited in the control namespace".to_string());
            }
            self.authorize(principal.clone(), &path, PermMask::READ)?;
            let qid = self.qid_of(&path, None);
            if let Some(aux) = fid.aux.as_mut() {
                aux.open = None;
            }
            self.stats.opens += 1;
            return Ok((qid, 0));
        }
        let mut entry = self.fs_mut()?.lookup(fs_path(&path)).map_err(words)?;
        if truncate {
            if entry.kind == KIND_DIR {
                return Err("is a directory".to_string());
            }
            self.authorize(principal.clone(), &path, requested.union(PermMask::WRITE))?;
            self.truncate_to_zero(principal.clone(), &path)?;
            entry = self.fs_mut()?.lookup(fs_path(&path)).map_err(words)?;
        }
        let opened = {
            let fs = self.fs_mut()?;
            fs.open_as(principal, fs_path(&path), requested)
        };
        let handle = match opened {
            Ok(handle) => handle,
            Err(error) => {
                self.stats.denied += u64::from(error == FossilError::PermissionDenied);
                return Err(words(error));
            }
        };
        let qid = qid_for(&path, entry.kind == KIND_DIR, entry.size, entry.mtime);
        if let Some(aux) = fid.aux.as_mut() {
            aux.open = Some(handle);
        }
        self.stats.opens += 1;
        Ok((qid, 0))
    }

    fn create(
        &mut self,
        fid: &mut Fid<FidState>,
        name: &[u8],
        perm: u32,
        mode: u8,
    ) -> Result<(Qid, u32)> {
        let (base, principal) = {
            let aux = fid.aux.as_ref().ok_or("unknown fid")?;
            (aux.path.clone(), aux.principal.clone())
        };
        if is_snapshot_area(&base) {
            return Err(FossilError::ReadOnly.to_string());
        }
        if self.is_ctl(&base) || self.is_synthetic_dir(&base) {
            return Err("create prohibited in the control namespace".to_string());
        }
        if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') {
            return Err("bad file name".to_string());
        }
        let path = join_path(&base, name);
        if is_snapshot_area(&path) {
            return Err(FossilError::ReadOnly.to_string());
        }
        if self.is_ctl(&path) || self.is_synthetic_dir(&path) {
            return Err("create prohibited in the control namespace".to_string());
        }
        let directory = perm & DMDIR != 0;
        let requested = requested_perms(mode)?;
        if directory && (mode & 3) != OREAD {
            return Err("is a directory".to_string());
        }
        self.touch_mode(if directory { 0o755 } else { perm & 0o777 });
        let created = {
            let fs = self.fs_mut()?;
            if directory {
                fs.mkdir_as(principal.clone(), fs_path(&path))
            } else {
                fs.create_as(principal.clone(), fs_path(&path))
            }
        };
        let entry = match created {
            Ok(entry) => entry,
            Err(error) => {
                self.stats.denied += u64::from(error == FossilError::PermissionDenied);
                return Err(words(error));
            }
        };
        let opened = {
            let fs = self.fs_mut()?;
            let need = if directory { PermMask::READ } else { requested };
            fs.open_as(principal, fs_path(&path), need)
        };
        let handle = match opened {
            Ok(handle) => handle,
            Err(error) => {
                self.stats.denied += u64::from(error == FossilError::PermissionDenied);
                return Err(words(error));
            }
        };
        let qid = qid_for(&path, directory, entry.size, entry.mtime);
        if let Some(aux) = fid.aux.as_mut() {
            aux.path = path;
            aux.open = Some(handle);
            aux.pending = if directory { None } else { Some(Vec::new()) };
        }
        self.stats.creates += 1;
        Ok((qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<FidState>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        if offset < 0 {
            return Err("bad offset".to_string());
        }
        let (path, principal) = {
            let aux = fid.aux.as_ref().ok_or("unknown fid")?;
            (aux.path.clone(), aux.principal.clone())
        };
        let n = if is_snapshot_area(&path) {
            self.authorize(principal.clone(), &path, PermMask::READ)?;
            let is_dir = is_snapshot_namespace(&path)
                || self.snapshot_lookup(&path)?.kind == KIND_DIR;
            if is_dir {
                let listing = self.snapshot_listing(&path, &fid.uid)?;
                copy_dir_out(&listing, offset as usize, buf)
            } else {
                self.snapshot_read(&path, offset, buf)?
            }
        } else if self.is_ctl(&path) {
            self.authorize(principal.clone(), &path, PermMask::READ)?;
            copy_out(&self.ctl_output, offset as usize, buf)
        } else if self.is_synthetic_dir(&path) {
            let listing = self.listing(fid)?;
            copy_dir_out(&listing, offset as usize, buf)
        } else {
            let is_dir = {
                let entry = self.fs_mut()?.lookup(fs_path(&path)).map_err(words)?;
                entry.kind == KIND_DIR
            };
            if is_dir {
                let listing = self.listing(fid)?;
                copy_dir_out(&listing, offset as usize, buf)
            } else {
                self.read_file(fid, offset, buf)?
            }
        };
        self.stats.reads += 1;
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<FidState>, offset: i64, data: &[u8]) -> Result<u32> {
        if offset < 0 {
            return Err("bad offset".to_string());
        }
        let (path, principal) = {
            let aux = fid.aux.as_ref().ok_or("unknown fid")?;
            (aux.path.clone(), aux.principal.clone())
        };
        if is_snapshot_area(&path) {
            return Err(FossilError::ReadOnly.to_string());
        }
        if self.is_ctl(&path) {
            self.run_ctl(principal.clone(), data)?;
            self.stats.writes += 1;
            return Ok(data.len() as u32);
        }
        if self.is_synthetic_dir(&path) {
            return Err("is a directory".to_string());
        }
        self.authorize(principal.clone(), &path, PermMask::WRITE)?;
        let mode = self.mode_of(&path, 0o644);
        self.touch_mode(mode);
        let buffered = {
            let aux = fid.aux.as_mut().ok_or("unknown fid")?;
            if let Some(buffer) = aux.pending.as_mut() {
                let start = offset as usize;
                let end = start.checked_add(data.len()).ok_or("bad offset")?;
                if buffer.len() < end {
                    buffer.resize(end, 0);
                }
                buffer[start..end].copy_from_slice(data);
                true
            } else {
                false
            }
        };
        if buffered {
            self.stats.writes += 1;
            return Ok(data.len() as u32);
        }
        let outcome = {
            let aux = fid.aux.as_mut().ok_or("unknown fid")?;
            let handle = aux.open.as_mut().ok_or("file is not open")?;
            let fs = self.fs_mut()?;
            fs.write_open_as(handle, offset as u64, data)
        };
        match outcome {
            Ok(()) => {}
            Err(error) => {
                self.stats.denied += u64::from(error == FossilError::PermissionDenied);
                return Err(words(error));
            }
        }
        self.stats.writes += 1;
        Ok(data.len() as u32)
    }

    fn remove(&mut self, fid: &mut Fid<FidState>) -> Result<()> {
        let (path, principal) = {
            let aux = fid.aux.as_ref().ok_or("unknown fid")?;
            (aux.path.clone(), aux.principal.clone())
        };
        if is_snapshot_area(&path) {
            return Err(FossilError::ReadOnly.to_string());
        }
        if self.is_ctl(&path) || self.is_synthetic_dir(&path) {
            return Err("remove prohibited".to_string());
        }
        self.flush_pending(fid)?;
        self.touch();
        let removed = {
            let fs = self.fs_mut()?;
            fs.remove_as(principal, fs_path(&path))
        };
        match removed {
            Ok(()) => {}
            Err(error) => {
                self.stats.denied += u64::from(error == FossilError::PermissionDenied);
                return Err(words(error));
            }
        }
        self.stats.removes += 1;
        Ok(())
    }

    fn stat(&mut self, fid: &Fid<FidState>) -> Result<Stat> {
        let aux = fid.aux.as_ref().ok_or("unknown fid")?;
        let path = aux.path.clone();
        let principal = aux.principal.clone();
        if is_snapshot_area(&path) {
            self.authorize(principal.clone(), &path, PermMask::STAT)?;
            let stat = self.snapshot_stat(&path, &fid.uid)?;
            self.stats.stats += 1;
            return Ok(stat);
        }
        if self.is_ctl(&path) {
            self.authorize(principal.clone(), &path, PermMask::STAT)?;
            self.stats.stats += 1;
            return Ok(self.stat_of_ctl(&fid.uid));
        }
        if self.is_synthetic_dir(&path) {
            self.authorize(principal.clone(), &path, PermMask::STAT)?;
            self.stats.stats += 1;
            return Ok(self.stat_of_ctl_dir(&path, &fid.uid));
        }
        self.authorize(principal.clone(), &path, PermMask::STAT)?;
        let entry = self.fs_mut()?.lookup(fs_path(&path)).map_err(words)?;
        let pending_len =
            fid.aux.as_ref().and_then(|aux| aux.pending.as_ref()).map(|bytes| bytes.len());
        self.stats.stats += 1;
        let mut stat = self.stat_of_entry(&path, &entry, &fid.uid);
        if let Some(length) = pending_len {
            stat.length = length as i64;
        }
        Ok(stat)
    }

    fn has_wstat(&self) -> bool {
        true
    }

    fn wstat(&mut self, fid: &mut Fid<FidState>, stat: &Stat) -> Result<()> {
        let (path, principal) = {
            let aux = fid.aux.as_ref().ok_or("unknown fid")?;
            (aux.path.clone(), aux.principal.clone())
        };
        if is_snapshot_area(&path) {
            return Err(FossilError::ReadOnly.to_string());
        }
        if self.is_ctl(&path) || self.is_synthetic_dir(&path) {
            return Err("wstat prohibited in the control namespace".to_string());
        }
        self.authorize(principal.clone(), &path, PermMask::WSTAT)?;
        self.flush_pending(fid)?;
        if stat.mode != 0xffff_ffff
            || stat.mtime != 0xffff_ffff
            || !stat.uid.is_empty()
            || !stat.gid.is_empty()
            || !stat.muid.is_empty()
        {
            return Err("wstat: only a rename or truncation is supported".to_string());
        }
        if stat.length != -1 {
            if stat.length != 0 {
                return Err("wstat: length can only be truncated to zero".to_string());
            }
            if fid.aux.as_ref().is_some_and(|aux| aux.open.is_some()) {
                return Err("wstat: truncate a closed fid".to_string());
            }
        }
        let mut current = path;
        if !stat.name.is_empty() {
            if current == b"/" {
                return Err("wstat: cannot rename root".to_string());
            }
            if stat.name == b"." || stat.name == b".." || stat.name.contains(&b'/') {
                return Err("wstat: bad name".to_string());
            }
            let target = join_path(&parent_of(&current), &stat.name);
            if is_snapshot_area(&target) {
                return Err(FossilError::ReadOnly.to_string());
            }
            if self.is_ctl(&target) || self.is_synthetic_dir(&target) {
                return Err("wstat: target is the control namespace".to_string());
            }
            let mode = self.mode_of(&current, 0o644);
            self.touch_mode(mode);
            self.fs_mut()?
                .rename_as(principal.clone(), fs_path(&current), fs_path(&target))
                .map_err(words)?;
            current = target;
        }
        if stat.length != -1 {
            self.truncate_to_zero(principal.clone(), &current)?;
        }
        if let Some(aux) = fid.aux.as_mut() {
            aux.path = current;
        }
        self.stats.wstats += 1;
        Ok(())
    }

    fn authenticated_client_id(&self) -> Option<u32> {
        Some(0)
    }

    fn sync(&mut self, fid: &mut Fid<FidState>, lease_generation: u64) -> Result<()> {
        let current = self.lease_generation(fid);
        self.validate_sync_generation(fid, lease_generation, current)?;
        let aux = fid.aux.as_ref().ok_or("unknown fid")?;
        if aux.open.is_none() {
            return Err("file is not open".to_string());
        }
        self.flush_pending(fid)?;
        self.fs_mut()?.flush().map_err(words)?;
        Ok(())
    }

    fn volatility(&self, fid: &Fid<FidState>) -> VolatilityClass {
        let Some(aux) = fid.aux.as_ref() else {
            return VolatilityClass::Volatile;
        };
        if self.is_ctl(&aux.path)
            || self.is_synthetic_dir(&aux.path)
            || is_snapshot_namespace(&aux.path)
        {
            VolatilityClass::Volatile
        } else if snapshot_parts(&aux.path).is_some() {
            VolatilityClass::Immutable
        } else {
            VolatilityClass::Leased
        }
    }

    fn clunked(&mut self, mut fid: Fid<FidState>) {
        let _ = self.flush_pending(&mut fid);
    }

    fn ended(&mut self) {
        self.pending_clones.clear();
    }
}

/// The principal an attach name maps to: a bare canonical decimal or
/// `native:<uid>` is a serving-domain principal; `anon`, `none`, empty, and
/// every other unverified name (including any `federated:` spelling, which
/// cannot carry explicit verified provider/group evidence) is Tier-0.
pub fn principal_for(uname: &[u8]) -> RbacCaller {
    let name = uname;
    if name.is_empty() || name == b"anon" || name == b"none" {
        return RbacCaller::anonymous();
    }
    let text = match std::str::from_utf8(name) {
        Ok(text) => text,
        Err(_) => return RbacCaller::anonymous(),
    };
    if text.starts_with("federated:") {
        return RbacCaller::anonymous();
    }
    let rest = text.strip_prefix("native:").unwrap_or(text);
    match parse_u64(rest).and_then(|uid| Uid::new(uid).ok()) {
        Some(uid) => RbacCaller::native(uid),
        None => RbacCaller::anonymous(),
    }
}

fn parse_u64(text: &str) -> Option<u64> {
    if let Some(hex) = text.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse().ok()
    }
}

/// The permissions a 9P open mode asks for.
fn requested_perms(mode: u8) -> Result<PermMask> {
    Ok(match mode & 3 {
        OREAD => PermMask::READ,
        OWRITE => PermMask::WRITE,
        ORDWR => PermMask::READ.union(PermMask::WRITE),
        // The kernel executes through OEXEC and reads the staged image
        // through the same open handle, so EXEC carries READ.
        _ => PermMask::EXEC.union(PermMask::READ),
    })
}

/// The canonical child of `base`.
fn join_path(base: &[u8], name: &[u8]) -> Vec<u8> {
    let mut path = base.to_vec();
    if path != b"/" {
        path.push(b'/');
    }
    path.extend_from_slice(name);
    path
}

/// The path as `fossil::Fs` takes it: without the leading slash, so a
/// 16,384-byte element at the root is exactly `PATHMAX` and not one more.
fn fs_path(path: &[u8]) -> &[u8] {
    path.strip_prefix(b"/").unwrap_or(path)
}

/// The canonical parent; `/` is its own parent.
fn parent_of(path: &[u8]) -> Vec<u8> {
    match path.iter().rposition(|byte| *byte == b'/') {
        Some(0) | None => vec![b'/'],
        Some(index) => path[..index].to_vec(),
    }
}

/// The last element of a canonical path; `/` has none.
fn last_name(path: &[u8]) -> Vec<u8> {
    match path.iter().rposition(|byte| *byte == b'/') {
        Some(index) => path[index + 1..].to_vec(),
        None => path.to_vec(),
    }
}

/// A stable qid: FNV-1a over the path, with the directory bit and the
/// file's size and mtime as the version.
fn qid_for(path: &[u8], directory: bool, size: u64, mtime: u64) -> Qid {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in path {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    if hash == 0 {
        hash = 1;
    }
    let vers = (size as u32) ^ (mtime as u32) ^ u32::from(directory);
    Qid::new(if directory { Qid::QTDIR } else { Qid::QTFILE }, vers, hash)
}

fn copy_out(bytes: &[u8], offset: usize, buf: &mut [u8]) -> usize {
    let Some(rest) = bytes.get(offset..) else { return 0 };
    let n = rest.len().min(buf.len());
    buf[..n].copy_from_slice(&rest[..n]);
    n
}

/// 9P2000 read(5): directory reads must return an integral number of stat(5) records.
fn copy_dir_out(bytes: &[u8], offset: usize, buf: &mut [u8]) -> usize {
    let Some(rest) = bytes.get(offset..) else { return 0 };
    let mut n = 0usize;
    while n + 2 <= rest.len() {
        let rec = 2 + u16::from_le_bytes([rest[n], rest[n + 1]]) as usize;
        if n + rec > rest.len() || n + rec > buf.len() {
            break;
        }
        n += rec;
    }
    buf[..n].copy_from_slice(&rest[..n]);
    n
}

fn words(error: FossilError) -> String {
    error.to_string()
}

fn now_epoch() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_secs()).unwrap_or(0)
}

fn hex32(score: &[u8; 32]) -> String {
    score.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod lease_volatility_tests {
    use super::*;
    use fossil::fs::Fs;
    use r9_9p::{
        Exts, Fid, Handler, Msg, NOFID, NOTAG, OREAD, Qid, VERSION_EXTENDED, decode_ext_msg,
        encode_ext_msg,
    };
    use std::io::{self, Read, Write};
    use venti::blockdev::SparseDevice;

    const MIB: u64 = 1024 * 1024;
    const LIVE: &[u8] = b"/n/dom/acme.r9/nodes/gpu04.nix";
    const COMPONENTS: [&[u8]; 5] = [b"n", b"dom", b"acme.r9", b"nodes", b"gpu04.nix"];
    const SNAP_COMPONENTS: [&[u8]; 7] =
        [b"snap", b"first", b"n", b"dom", b"acme.r9", b"nodes", b"gpu04.nix"];

    fn fixture() -> (FossilHandler<SparseDevice, ds::tpht::store::BoxedStore<WORDS>>, FsOptions) {
        let options = FsOptions::new(64 * MIB, 4 * 4096);
        let mut fs = Fs::format(SparseDevice::new(64 * MIB), options).expect("formats");
        for dir in [
            b"/n".as_slice(),
            b"/n/dom",
            b"/n/dom/acme.r9",
            b"/n/dom/acme.r9/nodes",
        ] {
            fs.mkdir(dir).expect("mkdir");
        }
        fs.create(LIVE).expect("create");
        fs.write(LIVE, 0, b"{ ... }: { }").expect("write");
        fs.commit(b"first", 1, CompressLevel::Three).expect("snapshot");
        let handler = FossilHandler::new(fs, options, DEFAULT_CTL.to_vec(), None);
        (handler, options)
    }

    #[derive(Default)]
    struct Duplex {
        inbox: Vec<u8>,
        at: usize,
        outbox: Vec<u8>,
    }

    impl Read for Duplex {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.inbox.len().saturating_sub(self.at));
            buf[..n].copy_from_slice(&self.inbox[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    impl Write for Duplex {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.outbox.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn live_files_are_leased_control_is_volatile_and_snapshots_are_immutable() {
        let (mut handler, _) = fixture();
        let mut root_fid: Fid<FidState> = Fid::new(1);
        handler.attach(&mut root_fid, b"glenda", b"").expect("attach");
        for name in COMPONENTS {
            handler.walk1(&mut root_fid, name).expect("walk");
        }
        assert_eq!(root_fid.qid.r#type, Qid::QTFILE, "the qid type stays plain QTFILE");
        assert_eq!(handler.volatility(&root_fid), VolatilityClass::Leased);
        let (opened, _) = handler.open(&mut root_fid, OREAD).expect("open live");
        assert_eq!(opened.r#type, Qid::QTFILE);
        let mut buf = [0u8; 64];
        let n = handler.read(&mut root_fid, 0, &mut buf).expect("read live");
        assert_eq!(&buf[..n], b"{ ... }: { }");

        let mut ctl_fid: Fid<FidState> = Fid::new(2);
        handler.attach(&mut ctl_fid, b"glenda", b"").expect("attach ctl");
        handler.walk1(&mut ctl_fid, b"adm").expect("walk adm");
        assert_eq!(handler.volatility(&ctl_fid), VolatilityClass::Volatile);
        handler.walk1(&mut ctl_fid, b"ctl").expect("walk ctl");
        assert_eq!(handler.volatility(&ctl_fid), VolatilityClass::Volatile);

        let mut snap_fid: Fid<FidState> = Fid::new(3);
        handler.attach(&mut snap_fid, b"glenda", b"").expect("attach snap");
        handler.walk1(&mut snap_fid, b"snap").expect("walk snap namespace");
        assert_eq!(handler.volatility(&snap_fid), VolatilityClass::Volatile);
        for name in &SNAP_COMPONENTS[1..7] {
            handler.walk1(&mut snap_fid, name).expect("walk snapshot");
        }
        assert_eq!(handler.volatility(&snap_fid), VolatilityClass::Immutable);
        let (snap_qid, _) = handler.open(&mut snap_fid, OREAD).expect("open snapshot");
        assert_eq!(snap_qid.r#type, Qid::QTFILE);
        let n = handler.read(&mut snap_fid, 0, &mut buf).expect("read snapshot");
        assert_eq!(&buf[..n], b"{ ... }: { }");
        assert!(handler.write(&mut snap_fid, 0, b"changed").is_err());
        assert!(handler.remove(&mut snap_fid).is_err());
    }

    #[test]
    fn extended_serve_emits_qid_volatility_and_revokes_on_write() {
        let (mut handler, _) = fixture();
        let mut input = Vec::new();
        input.extend_from_slice(
            &Msg::Tversion { tag: NOTAG, msize: 8192, version: VERSION_EXTENDED.to_vec() }
                .to_vec()
                .unwrap(),
        );
        let walk_live = Msg::Twalk {
            tag: 2,
            fid: 1,
            newfid: 2,
            wname: COMPONENTS.iter().map(|name| name.to_vec()).collect(),
        };
        let walk_snap = Msg::Twalk {
            tag: 4,
            fid: 1,
            newfid: 3,
            wname: SNAP_COMPONENTS[..7].iter().map(|name| name.to_vec()).collect(),
        };
        for request in [
            Msg::Tattach {
                tag: 1,
                fid: 1,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: Vec::new(),
            },
            walk_live,
            Msg::Topen { tag: 3, fid: 2, mode: OWRITE },
            walk_snap,
            Msg::Twrite { tag: 5, fid: 2, offset: 0, data: b"updated".to_vec() },
        ] {
            input.extend_from_slice(&encode_ext_msg(&request, &Exts::default()).unwrap());
        }
        let mut conn = Duplex { inbox: input, ..Duplex::default() };
        r9_9p::serve(&mut conn, &mut handler).expect("extended serve");
        let mut rest = conn.outbox.as_slice();
        let (version, took) = Msg::decode(rest).expect("classic Rversion");
        assert!(matches!(
            version,
            Msg::Rversion { version, .. } if version == VERSION_EXTENDED
        ));
        rest = &rest[took..];
        let mut replies = Vec::new();
        while !rest.is_empty() {
            let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            let (msg, frame) = decode_ext_msg(&rest[..size]).expect("extended reply");
            replies.push((msg, frame.exts));
            rest = &rest[size..];
        }
        assert_eq!(replies.len(), 6, "{replies:?}");
        assert_eq!(
            replies[0].1.qid_volatility.unwrap().class,
            VolatilityClass::Leased.as_byte()
        );
        assert_eq!(
            replies[1].1.qid_volatility.unwrap().class,
            VolatilityClass::Leased.as_byte()
        );
        assert_eq!(
            replies[2].1.qid_volatility.unwrap().class,
            VolatilityClass::Leased.as_byte()
        );
        assert_eq!(replies[2].1.qid_volatility.unwrap().granted_mode, 2);
        assert_eq!(
            replies[3].1.qid_volatility.unwrap().class,
            VolatilityClass::Immutable.as_byte()
        );
        assert_eq!(replies[3].1.qid_volatility.unwrap().lease_gen, 0);
        assert!(matches!(replies[4].0, Msg::Rwrite { .. }));
        let opened_path = match &replies[2].0 {
            Msg::Ropen { qid, .. } => qid.path,
            other => panic!("expected Ropen, got {other:?}"),
        };
        match &replies[5].0 {
            Msg::TleaseRevoke { qid_path, lease_gen, target_mode, .. } => {
                assert_eq!(*qid_path, opened_path);
                assert_eq!(*lease_gen, 2);
                assert_eq!(*target_mode, 2);
            }
            other => panic!("expected Tlease_revoke, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod durability_sync_tests {
    use super::*;
    use ds::tpht::store::BoxedStore;
    use fossil::fs::FsOptions;
    use r9_9p::{
        Fid, Handler, Msg, NOFID, NOTAG, ORDWR, OWRITE, Server, VERSION_EXTENDED,
    };
    use std::cell::Cell;
    use std::rc::Rc;
    use venti::blockdev::{BlockDevice, DevError, SparseDevice};
    use venti::index::WORDS;

    const MIB: u64 = 1024 * 1024;
    const FEAT_BURST_FENCED_WRITES: u32 = 1 << 5;

    #[derive(Clone)]
    struct Shared {
        fail_writes: Rc<Cell<bool>>,
        fail_flush: Rc<Cell<bool>>,
        flush_unsupported: Rc<Cell<bool>>,
        flushes: Rc<Cell<u64>>,
    }

    impl Shared {
        fn new() -> Shared {
            Shared {
                fail_writes: Rc::new(Cell::new(false)),
                fail_flush: Rc::new(Cell::new(false)),
                flush_unsupported: Rc::new(Cell::new(false)),
                flushes: Rc::new(Cell::new(0)),
            }
        }
    }

    struct FaultyDevice {
        inner: SparseDevice,
        shared: Shared,
    }

    impl BlockDevice for FaultyDevice {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::result::Result<(), DevError> {
            self.inner.read_at(offset, buf)
        }

        fn write_at(&mut self, offset: u64, buf: &[u8]) -> std::result::Result<(), DevError> {
            if self.shared.fail_writes.get() {
                return Err(DevError::Io);
            }
            self.inner.write_at(offset, buf)
        }

        fn flush(&mut self) -> std::result::Result<(), DevError> {
            self.shared.flushes.set(self.shared.flushes.get() + 1);
            if self.shared.fail_flush.get() {
                return Err(if self.shared.flush_unsupported.get() {
                    DevError::Unsupported
                } else {
                    DevError::Io
                });
            }
            self.inner.flush()
        }

        fn size(&self) -> u64 {
            self.inner.size()
        }
    }

    type TestHandler = FossilHandler<FaultyDevice, BoxedStore<WORDS>>;

    fn options() -> FsOptions {
        FsOptions::new(64 * MIB, 4 * 4096)
    }

    fn fixture() -> (TestHandler, Shared) {
        let shared = Shared::new();
        let dev = FaultyDevice { inner: SparseDevice::new(64 * MIB), shared: shared.clone() };
        let fs = Fs::format(dev, options()).expect("formats");
        (FossilHandler::new(fs, options(), DEFAULT_CTL.to_vec(), None), shared)
    }

    fn create_file(handler: &mut TestHandler, name: &[u8]) -> Fid<FidState> {
        let mut root: Fid<FidState> = Fid::new(1);
        handler.attach(&mut root, b"glenda", b"").expect("attach");
        let mut file: Fid<FidState> = Fid::new(2);
        handler.clone(&root, &mut file).expect("clone");
        handler.create(&mut file, name, 0o644, ORDWR).expect("create");
        file
    }

    #[test]
    fn sync_flushes_pending_and_store_then_succeeds() {
        let (mut handler, shared) = fixture();
        let mut file = create_file(&mut handler, b"synced");
        handler.write(&mut file, 0, b"pending data").expect("buffer write");
        assert_eq!(
            file.aux.as_ref().and_then(|aux| aux.pending.as_deref()),
            Some(&b"pending data"[..])
        );
        let flushes_before = shared.flushes.get();
        handler.sync(&mut file, 0).expect("clean sync");
        assert!(file.aux.as_ref().is_some_and(|aux| aux.pending.is_none()));
        assert!(shared.flushes.get() > flushes_before, "Fs::flush must reach the device");
        let mut buf = [0u8; 12];
        let n = handler.read(&mut file, 0, &mut buf).expect("read back");
        assert_eq!(&buf[..n], b"pending data");
    }

    #[test]
    fn pending_write_failure_returns_error_and_keeps_fid_and_pending() {
        let (mut handler, shared) = fixture();
        let mut file = create_file(&mut handler, b"pending-fail");
        handler.write(&mut file, 0, b"keep me").expect("buffer write");
        shared.fail_writes.set(true);
        assert!(handler.sync(&mut file, 0).is_err());
        assert!(handler.fs().is_some(), "a failed pending write keeps the filesystem");
        let aux = file.aux.as_ref().expect("fid retained");
        assert!(aux.open.is_some(), "open handle retained");
        assert_eq!(aux.pending.as_deref(), Some(&b"keep me"[..]), "pending data retained");
        shared.fail_writes.set(false);
        handler.sync(&mut file, 0).expect("retry succeeds");
        assert!(file.aux.as_ref().is_some_and(|aux| aux.pending.is_none()));
        let mut buf = [0u8; 7];
        let n = handler.read(&mut file, 0, &mut buf).expect("read back");
        assert_eq!(&buf[..n], b"keep me");
    }

    #[test]
    fn store_flush_failure_returns_error_and_keeps_fid() {
        let (mut handler, shared) = fixture();
        let mut file = create_file(&mut handler, b"flush-fail");
        shared.fail_flush.set(true);
        shared.flush_unsupported.set(true);
        let error = handler.sync(&mut file, 0).expect_err("store flush failure");
        assert!(error.contains("Unsupported"), "Unsupported must propagate, got {error}");
        assert!(handler.fs().is_some(), "a failed sync keeps the filesystem");
        let aux = file.aux.as_ref().expect("fid retained");
        assert!(aux.open.is_some(), "open handle retained");
        shared.fail_flush.set(false);
        handler.sync(&mut file, 0).expect("retry succeeds");
    }

    #[test]
    fn sync_rejects_unknown_and_closed_fids() {
        let (mut handler, _) = fixture();
        let mut unknown: Fid<FidState> = Fid::new(9);
        assert!(handler.sync(&mut unknown, 0).is_err());
        let mut file = create_file(&mut handler, b"closed");
        file.aux.as_mut().expect("aux").open = None;
        assert!(handler.sync(&mut file, 0).is_err());
    }

    #[test]
    fn server_rejects_wrong_lease_and_closed_fid_and_returns_rsync() {
        let (mut handler, _shared) = fixture();
        let _ = create_file(&mut handler, b"leased");
        let mut server: Server<TestHandler> = Server::new();
        server.set_supported_features(FEAT_BURST_FENCED_WRITES);
        let (reply, _) = server.handle_extended(
            Msg::TversionFeature {
                tag: NOTAG,
                msize: 8192,
                version: VERSION_EXTENDED.to_vec(),
                feature_mask: FEAT_BURST_FENCED_WRITES,
            },
            &mut handler,
        );
        assert!(matches!(reply, Msg::RversionFeature { .. }), "{reply:?}");
        let (reply, _) = server.handle_extended(
            Msg::Tattach {
                tag: 1,
                fid: 1,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: Vec::new(),
            },
            &mut handler,
        );
        assert!(matches!(reply, Msg::Rattach { .. }), "{reply:?}");
        let (reply, _) = server.handle_extended(
            Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"leased".to_vec()] },
            &mut handler,
        );
        let file_path = match reply {
            Msg::Rwalk { wqid, .. } => wqid[0].path,
            other => panic!("expected Rwalk, got {other:?}"),
        };
        let (reply, _) = server.handle_extended(
            Msg::Topen { tag: 3, fid: 2, mode: OWRITE },
            &mut handler,
        );
        assert!(matches!(reply, Msg::Ropen { .. }), "{reply:?}");
        server.set_lease_generation(file_path, 5);
        let handle = 2u64.to_le_bytes();
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 9, lease_generation: 4 },
            handle,
            &mut handler,
        );
        assert_eq!(
            reply,
            Msg::Rerror { tag: 9, ename: b"stale lease generation".to_vec() }
        );
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 10, lease_generation: 6 },
            handle,
            &mut handler,
        );
        assert_eq!(
            reply,
            Msg::Rerror { tag: 10, ename: b"invalid lease generation".to_vec() }
        );
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 11, lease_generation: 5 },
            handle,
            &mut handler,
        );
        assert_eq!(reply, Msg::Rsync { tag: 11 });
        let (reply, _) = server.handle_extended(
            Msg::Tclunk { tag: 12, fid: 2 },
            &mut handler,
        );
        assert_eq!(reply, Msg::Rclunk { tag: 12 });
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 13, lease_generation: 5 },
            handle,
            &mut handler,
        );
        assert_eq!(reply, Msg::Rerror { tag: 13, ename: b"unknown fid".to_vec() });
    }
}
