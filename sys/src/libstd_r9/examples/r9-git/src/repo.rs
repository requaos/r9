//! Repository core: object database, refs, index, trees, worktree checkout,
//! geometric gc, multi-pack-index, and local transport primitives.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::geometric::{GeometricPlan, PackSummary, plan_geometric_repack};
use crate::git::{
    Commit, IndexEntry, Oid, ObjectKind, TreeEntry, encode_index, encode_loose_object,
    encode_tree, file_stat, hash_object, parse_index, parse_loose_object, parse_tree,
    sha1_bytes, zlib_compress, zlib_decompress,
};
use crate::pack::{PackReader, PackWriteResult, idx_object_count, write_pack};
use crate::paged_pack::CacheStats;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Default)]
pub struct GcOptions {
    pub geometric_factor: u64,
    pub force_full_repack: bool,
    pub aggressive: bool,
    pub full: bool,
    pub stats: bool,
}

#[derive(Clone, Debug, Default)]
pub struct GcOutcome {
    pub plan: Option<GeometricPlan>,
    pub new_pack: Option<PackWriteResult>,
    pub merged_objects: u64,
    pub loose_removed: u64,
    pub packs_before: usize,
    pub packs_after: usize,
    pub stats: CacheStats,
    pub remaining_packs: Vec<PackSummary>,
}

#[derive(Clone, Debug)]
pub struct Repository {
    pub root: PathBuf,
    pub git_dir: PathBuf,
    pub cache_mib: u64,
}

pub fn clean_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

fn is_git_dir(dir: &Path) -> bool {
    dir.join("HEAD").is_file() && dir.join("objects").is_dir()
}

impl Repository {
    pub fn open(path: impl AsRef<Path>) -> Result<Repository, String> {
        Self::open_with_cache_mib(path, crate::pack::default_cache_mib())
    }

    pub fn open_with_cache_mib(
        path: impl AsRef<Path>,
        cache_mib: u64,
    ) -> Result<Repository, String> {
        let raw = path.as_ref();
        let start = if raw.is_absolute() {
            clean_path(raw)
        } else {
            clean_path(
                &std::env::current_dir()
                    .map_err(|e| format!("current_dir: {e}"))?
                    .join(raw),
            )
        };
        let mut cur = start;
        loop {
            let dotgit = cur.join(".git");
            if dotgit.is_dir() {
                return Ok(Repository {
                    root: cur,
                    git_dir: dotgit,
                    cache_mib,
                });
            }
            if dotgit.is_file() {
                let text = fs::read_to_string(&dotgit)
                    .map_err(|e| format!("read {}: {e}", dotgit.display()))?;
                if let Some(rest) = text.trim().strip_prefix("gitdir:") {
                    let target = Path::new(rest.trim());
                    let git_dir = if target.is_absolute() {
                        clean_path(target)
                    } else {
                        clean_path(&cur.join(target))
                    };
                    return Ok(Repository {
                        root: cur,
                        git_dir,
                        cache_mib,
                    });
                }
            }
            if is_git_dir(&cur) {
                return Ok(Repository {
                    root: cur.clone(),
                    git_dir: cur,
                    cache_mib,
                });
            }
            if !cur.pop() {
                break;
            }
        }
        Err(format!("not a git repository: {}", raw.display()))
    }

    pub fn init(path: impl AsRef<Path>) -> Result<Repository, String> {
        Self::init_with_cache_mib(path, crate::pack::default_cache_mib())
    }

    pub fn init_with_cache_mib(
        path: impl AsRef<Path>,
        cache_mib: u64,
    ) -> Result<Repository, String> {
        let raw = path.as_ref();
        let root = if raw.is_absolute() {
            clean_path(raw)
        } else {
            clean_path(
                &std::env::current_dir()
                    .map_err(|e| format!("current_dir: {e}"))?
                    .join(raw),
            )
        };
        fs::create_dir_all(&root)
            .map_err(|e| format!("create {}: {e}", root.display()))?;
        let git_dir = root.join(".git");
        for sub in [
            "objects",
            "objects/info",
            "objects/pack",
            "refs",
            "refs/heads",
            "refs/tags",
            "refs/remotes",
        ] {
            fs::create_dir_all(git_dir.join(sub))
                .map_err(|e| format!("create .git/{sub}: {e}"))?;
        }
        let head = git_dir.join("HEAD");
        if !head.exists() {
            fs::write(&head, "ref: refs/heads/main\n")
                .map_err(|e| format!("write HEAD: {e}"))?;
        }
        let config = git_dir.join("config");
        if !config.exists() {
            fs::write(
                &config,
                "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n",
            )
            .map_err(|e| format!("write config: {e}"))?;
        }
        Ok(Repository {
            root,
            git_dir,
            cache_mib,
        })
    }

    pub fn common_dir(&self) -> PathBuf {
        let marker = self.git_dir.join("commondir");
        if marker.is_file() {
            if let Ok(text) = fs::read_to_string(&marker) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    let target = PathBuf::from(trimmed);
                    return if target.is_absolute() {
                        clean_path(&target)
                    } else {
                        clean_path(&self.git_dir.join(target))
                    };
                }
            }
        }
        self.git_dir.clone()
    }

    pub fn objects_dir(&self) -> PathBuf {
        self.common_dir().join("objects")
    }

    pub fn pack_dir(&self) -> PathBuf {
        self.objects_dir().join("pack")
    }

    pub fn index_path(&self) -> PathBuf {
        self.git_dir.join("index")
    }

    // ---------- refs ----------

    pub fn read_head_raw(&self) -> Result<String, String> {
        fs::read_to_string(self.git_dir.join("HEAD"))
            .map(|s| s.trim().to_string())
            .map_err(|e| format!("read HEAD: {e}"))
    }

    pub fn current_branch(&self) -> Option<String> {
        self.read_head_raw()
            .ok()
            .and_then(|raw| raw.strip_prefix("ref: ").map(|s| s.to_string()))
            .and_then(|r| r.strip_prefix("refs/heads/").map(|s| s.to_string()))
    }

    fn read_packed_refs(&self) -> BTreeMap<String, Oid> {
        let mut out = BTreeMap::new();
        let Ok(text) = fs::read_to_string(self.common_dir().join("packed-refs")) else {
            return out;
        };
        for line in text.lines() {
            if line.starts_with('#') || line.starts_with('^') || line.trim().is_empty() {
                continue;
            }
            if let Some((oid_text, name)) = line.split_once(' ') {
                if let Ok(oid) = Oid::from_hex(oid_text.trim()) {
                    out.insert(name.trim().to_string(), oid);
                }
            }
        }
        out
    }

    fn resolve_ref_opt(&self, refname: &str) -> Result<Option<Oid>, String> {
        if refname == "HEAD" {
            let raw = self.read_head_raw()?;
            if let Some(target) = raw.strip_prefix("ref: ") {
                return self.resolve_ref_opt(target.trim());
            }
            if raw.is_empty() {
                return Ok(None);
            }
            return Oid::from_hex(&raw).map(Some);
        }
        let path = self.common_dir().join(refname);
        if path.is_file() {
            let text = fs::read_to_string(&path)
                .map_err(|e| format!("read ref {refname}: {e}"))?;
            let text = text.trim();
            if let Some(target) = text.strip_prefix("ref: ") {
                return self.resolve_ref_opt(target.trim());
            }
            return Oid::from_hex(text).map(Some);
        }
        Ok(self.read_packed_refs().get(refname).copied())
    }

    pub fn resolve_ref(&self, name: &str) -> Result<Option<Oid>, String> {
        if name == "HEAD" {
            return self.resolve_ref_opt("HEAD");
        }
        if let Some(oid) = self.resolve_ref_opt(name)? {
            return Ok(Some(oid));
        }
        if !name.starts_with("refs/") {
            for prefix in ["refs/heads/", "refs/tags/", "refs/remotes/"] {
                let full = format!("{prefix}{name}");
                if let Some(oid) = self.resolve_ref_opt(&full)? {
                    return Ok(Some(oid));
                }
            }
        }
        Ok(None)
    }

    pub fn head_oid(&self) -> Result<Option<Oid>, String> {
        self.resolve_ref_opt("HEAD")
    }

    fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!(
            ".tmp-{}-{}-{}",
            path.file_name().and_then(|s| s.to_str()).unwrap_or("ref"),
            std::process::id(),
            id
        ));
        fs::write(&tmp, bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("rename {}: {e}", path.display())
        })
    }

    pub fn update_ref(&self, refname: &str, oid: Oid) -> Result<(), String> {
        let full = if refname.starts_with("refs/") {
            refname.to_string()
        } else {
            format!("refs/heads/{refname}")
        };
        let path = self.common_dir().join(&full);
        Self::atomic_write(&path, format!("{}\n", oid.to_hex()).as_bytes())
    }

    pub fn delete_ref(&self, refname: &str) -> Result<(), String> {
        let full = if refname.starts_with("refs/") {
            refname.to_string()
        } else {
            format!("refs/heads/{refname}")
        };
        let path = self.common_dir().join(&full);
        if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("remove {}: {e}", path.display()))?;
        }
        let packed = self.common_dir().join("packed-refs");
        if packed.is_file() {
            let text = fs::read_to_string(&packed).map_err(|e| format!("read packed-refs: {e}"))?;
            let kept: Vec<&str> = text
                .lines()
                .filter(|line| {
                    !line
                        .split_once(' ')
                        .map(|(_, name)| name.trim() == full)
                        .unwrap_or(false)
                })
                .collect();
            let mut new_text = kept.join("\n");
            if !new_text.is_empty() {
                new_text.push('\n');
            }
            Self::atomic_write(&packed, new_text.as_bytes())?;
        }
        Ok(())
    }

    pub fn set_head_symbolic(&self, branch: &str) -> Result<(), String> {
        let name = if branch.starts_with("refs/heads/") {
            branch.to_string()
        } else {
            format!("refs/heads/{branch}")
        };
        Self::atomic_write(
            &self.git_dir.join("HEAD"),
            format!("ref: {name}\n").as_bytes(),
        )
    }

    pub fn set_head_detached(&self, oid: Oid) -> Result<(), String> {
        Self::atomic_write(
            &self.git_dir.join("HEAD"),
            format!("{}\n", oid.to_hex()).as_bytes(),
        )
    }

    pub fn list_branches(&self) -> Result<Vec<String>, String> {
        let mut names: BTreeSet<String> = BTreeSet::new();
        let heads = self.common_dir().join("refs/heads");
        collect_ref_names(&heads, &heads, &mut names)?;
        for name in self.read_packed_refs().keys() {
            if let Some(rest) = name.strip_prefix("refs/heads/") {
                names.insert(rest.to_string());
            }
        }
        Ok(names.into_iter().collect())
    }

    pub fn resolve_rev(&self, rev: &str) -> Result<Oid, String> {
        let rev = rev.trim();
        if rev.is_empty() {
            return Err("empty revision".to_string());
        }
        let op_pos = rev.find(['~', '^']);
        let (base, ops) = match op_pos {
            Some(i) => (&rev[..i], &rev[i..]),
            None => (rev, ""),
        };
        let mut oid = self.resolve_rev_base(base)?;
        let mut chars = ops.chars().peekable();
        while let Some(c) = chars.next() {
            let mut num = String::new();
            while let Some(&d) = chars.peek() {
                if d.is_ascii_digit() {
                    num.push(d);
                    chars.next();
                } else {
                    break;
                }
            }
            let n: usize = if num.is_empty() {
                1
            } else {
                num.parse().map_err(|_| "bad revision suffix".to_string())?
            };
            if c == '~' {
                for _ in 0..n {
                    let commit = self.read_commit(oid)?;
                    oid = *commit
                        .parents
                        .first()
                        .ok_or_else(|| format!("{rev}: commit has no parent"))?;
                }
            } else {
                if n == 0 {
                    continue;
                }
                let commit = self.read_commit(oid)?;
                oid = *commit
                    .parents
                    .get(n - 1)
                    .ok_or_else(|| format!("{rev}: commit has no parent {n}"))?;
            }
        }
        Ok(oid)
    }

    fn resolve_rev_base(&self, base: &str) -> Result<Oid, String> {
        if base == "HEAD" || base == "@" {
            return self
                .head_oid()?
                .ok_or_else(|| "HEAD does not point at a commit yet".to_string());
        }
        if base.len() == 40 && base.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Oid::from_hex(base);
        }
        if let Some(oid) = self.resolve_ref(base)? {
            return Ok(oid);
        }
        if base.len() >= 4 && base.bytes().all(|b| b.is_ascii_hexdigit()) {
            let prefix = base.to_ascii_lowercase();
            let mut matches = Vec::new();
            for (oid, _) in self.list_loose_objects() {
                if oid.to_hex().starts_with(&prefix) {
                    matches.push(oid);
                }
            }
            for (_, idx, _) in self.list_pack_raw() {
                let mut index = crate::pack::PackIndex::open(&idx, self.cache_mib)?;
                for (oid, _) in index.entries()? {
                    if oid.to_hex().starts_with(&prefix) {
                        matches.push(oid);
                    }
                }
            }
            matches.sort();
            matches.dedup();
            if matches.len() == 1 {
                return Ok(matches[0]);
            }
            if matches.len() > 1 {
                return Err(format!("ambiguous short object id {base}"));
            }
        }
        Err(format!("unknown revision {base:?}"))
    }

    // ---------- objects ----------

    fn loose_path(&self, oid: Oid) -> PathBuf {
        let hex = oid.to_hex();
        self.objects_dir().join(&hex[..2]).join(&hex[2..])
    }

    pub fn write_object(&self, kind: ObjectKind, data: &[u8]) -> Result<Oid, String> {
        let oid = hash_object(kind, data);
        let path = self.loose_path(oid);
        if !path.is_file() && !self.has_object_in_packs(oid) {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("create {}: {e}", parent.display()))?;
            }
            let raw = encode_loose_object(kind, data);
            let compressed = zlib_compress(&raw)?;
            Self::atomic_write(&path, &compressed)?;
        }
        Ok(oid)
    }

    fn has_object_in_packs(&self, oid: Oid) -> bool {
        for (_, pack_path, idx_path) in self.list_pack_raw() {
            if let Ok(mut reader) = PackReader::open(&pack_path, &idx_path, self.cache_mib) {
                if let Ok(Some(_)) = reader.index.find(&oid) {
                    return true;
                }
            }
        }
        false
    }

    fn read_loose_object_path(&self, path: &Path) -> Result<(ObjectKind, Vec<u8>), String> {
        let compressed = fs::read(path).map_err(|e| format!("read object {}: {e}", path.display()))?;
        let raw = zlib_decompress(&compressed)?;
        parse_loose_object(&raw)
    }

    pub fn read_object(&self, oid: Oid) -> Result<(ObjectKind, Vec<u8>), String> {
        let loose = self.loose_path(oid);
        if loose.is_file() {
            return self.read_loose_object_path(&loose);
        }
        for (_, pack_path, idx_path) in self.list_pack_raw() {
            let mut reader = PackReader::open(&pack_path, &idx_path, self.cache_mib)?;
            if let Some(found) = reader.find_object(&oid)? {
                return Ok(found);
            }
        }
        Err(format!("object {oid} not found"))
    }

    pub fn has_object(&self, oid: Oid) -> bool {
        if self.loose_path(oid).is_file() {
            return true;
        }
        for (_, pack_path, idx_path) in self.list_pack_raw() {
            if let Ok(mut reader) = PackReader::open(&pack_path, &idx_path, self.cache_mib) {
                if let Ok(Some(_)) = reader.find_object(&oid) {
                    return true;
                }
            }
        }
        false
    }

    pub fn read_commit(&self, oid: Oid) -> Result<Commit, String> {
        let (kind, data) = self.read_object(oid)?;
        if kind != ObjectKind::Commit {
            return Err(format!("{oid} is not a commit"));
        }
        Commit::parse(&data)
    }

    pub fn read_tree(&self, oid: Oid) -> Result<Vec<TreeEntry>, String> {
        let (kind, data) = self.read_object(oid)?;
        if kind != ObjectKind::Tree {
            return Err(format!("{oid} is not a tree"));
        }
        parse_tree(&data)
    }

    pub fn list_loose_objects(&self) -> Vec<(Oid, PathBuf)> {
        let mut out = Vec::new();
        let Ok(rd) = fs::read_dir(self.objects_dir()) else {
            return out;
        };
        for ent in rd.flatten() {
            let dir = ent.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(dir_name) = dir.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if dir_name.len() != 2 || !dir_name.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let Ok(inner) = fs::read_dir(&dir) else {
                continue;
            };
            for e in inner.flatten() {
                let path = e.path();
                if !path.is_file() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if name.len() != 38 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
                    continue;
                }
                let full = format!("{dir_name}{name}");
                if let Ok(oid) = Oid::from_hex(&full) {
                    out.push((oid, path));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn list_pack_raw(&self) -> Vec<(String, PathBuf, PathBuf)> {
        let mut out = Vec::new();
        let Ok(rd) = fs::read_dir(self.pack_dir()) else {
            return out;
        };
        for ent in rd.flatten() {
            let idx_path = ent.path();
            let Some(name) = idx_path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !name.starts_with("pack-") || !name.ends_with(".idx") {
                continue;
            }
            let hash = name["pack-".len()..name.len() - ".idx".len()].to_string();
            let pack_path = self.pack_dir().join(format!("pack-{hash}.pack"));
            if pack_path.is_file() {
                out.push((hash, pack_path, idx_path));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn list_pack_summaries(&self) -> Result<(Vec<PackSummary>, CacheStats), String> {
        let mut out = Vec::new();
        let mut stats = CacheStats::default();
        for (hash, pack_path, idx_path) in self.list_pack_raw() {
            let (object_count, s) = idx_object_count(&idx_path, self.cache_mib)?;
            add_stats(&mut stats, &s);
            out.push(PackSummary {
                hash,
                object_count,
                pack_path,
                idx_path,
            });
        }
        Ok((out, stats))
    }

    /// Pack all currently loose objects into one fresh pack without touching
    /// any existing pack file; used by maintenance and the geometry tests.
    pub fn pack_loose_into_new_pack(&self) -> Result<Option<PackWriteResult>, String> {
        let loose = self.list_loose_objects();
        if loose.is_empty() {
            return Ok(None);
        }
        let mut objects = Vec::with_capacity(loose.len());
        for (oid, path) in &loose {
            let (kind, data) = self.read_loose_object_path(path)?;
            objects.push((*oid, kind, data));
        }
        let result = write_pack(&self.pack_dir(), objects)?;
        for (_, path) in &loose {
            let _ = fs::remove_file(path);
            if let Some(parent) = path.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
        Ok(Some(result))
    }

    // ---------- trees / index / checkout ----------

    pub fn read_index(&self) -> Result<Vec<IndexEntry>, String> {
        let path = self.index_path();
        if !path.is_file() {
            return Ok(Vec::new());
        }
        let bytes = fs::read(&path).map_err(|e| format!("read index: {e}"))?;
        parse_index(&bytes)
    }

    pub fn write_index(&self, entries: &[IndexEntry]) -> Result<(), String> {
        let bytes = encode_index(entries);
        Self::atomic_write(&self.index_path(), &bytes)
    }

    pub fn write_tree_from_files(
        &self,
        files: &BTreeMap<String, (u32, Oid)>,
    ) -> Result<Oid, String> {
        enum Node {
            Dir(BTreeMap<String, Node>),
            File(u32, Oid),
        }
        fn insert(map: &mut BTreeMap<String, Node>, parts: &[&str], mode: u32, oid: Oid) {
            if parts.is_empty() {
                return;
            }
            if parts.len() == 1 {
                map.insert(parts[0].to_string(), Node::File(mode, oid));
                return;
            }
            let entry = map
                .entry(parts[0].to_string())
                .or_insert_with(|| Node::Dir(BTreeMap::new()));
            if let Node::Dir(child) = entry {
                insert(child, &parts[1..], mode, oid);
            }
        }
        fn build(repo: &Repository, map: &BTreeMap<String, Node>) -> Result<Oid, String> {
            let mut entries = Vec::new();
            for (name, node) in map {
                match node {
                    Node::Dir(children) => {
                        let oid = build(repo, children)?;
                        entries.push(TreeEntry {
                            mode: 0o040000,
                            name: name.clone(),
                            oid,
                        });
                    }
                    Node::File(mode, oid) => {
                        entries.push(TreeEntry {
                            mode: *mode,
                            name: name.clone(),
                            oid: *oid,
                        });
                    }
                }
            }
            let data = encode_tree(&mut entries);
            repo.write_object(ObjectKind::Tree, &data)
        }
        let mut root: BTreeMap<String, Node> = BTreeMap::new();
        for (path, (mode, oid)) in files {
            let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
            insert(&mut root, &parts, *mode, *oid);
        }
        build(self, &root)
    }

    pub fn tree_from_index(&self, entries: &[IndexEntry]) -> Result<Oid, String> {
        let mut files = BTreeMap::new();
        for e in entries {
            files.insert(e.path.clone(), (e.mode, e.oid));
        }
        self.write_tree_from_files(&files)
    }

    pub fn flatten_tree(&self, tree: Oid) -> Result<BTreeMap<String, (u32, Oid)>, String> {
        let mut out = BTreeMap::new();
        self.flatten_tree_rec(tree, "", &mut out)?;
        Ok(out)
    }

    fn flatten_tree_rec(
        &self,
        tree: Oid,
        prefix: &str,
        out: &mut BTreeMap<String, (u32, Oid)>,
    ) -> Result<(), String> {
        for entry in self.read_tree(tree)? {
            let path = if prefix.is_empty() {
                entry.name.clone()
            } else {
                format!("{prefix}/{}", entry.name)
            };
            if entry.is_dir() {
                self.flatten_tree_rec(entry.oid, &path, out)?;
            } else {
                out.insert(path, (entry.mode, entry.oid));
            }
        }
        Ok(())
    }

    pub fn write_worktree_file_raw(&self, path: &str, data: &[u8]) -> Result<(), String> {
        let full = self.root.join(path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        fs::write(&full, data).map_err(|e| format!("write {}: {e}", full.display()))
    }

    pub fn head_files(&self) -> Result<BTreeMap<String, (u32, Oid)>, String> {
        match self.head_oid()? {
            Some(oid) => {
                let commit = self.read_commit(oid)?;
                self.flatten_tree(commit.tree)
            }
            None => Ok(BTreeMap::new()),
        }
    }

    pub fn commit_files(&self, commit_oid: Oid) -> Result<BTreeMap<String, (u32, Oid)>, String> {
        let commit = self.read_commit(commit_oid)?;
        self.flatten_tree(commit.tree)
    }

    pub fn write_worktree_file(&self, path: &str, mode: u32, oid: Oid) -> Result<u64, String> {
        let (kind, data) = self.read_object(oid)?;
        if kind != ObjectKind::Blob {
            return Err(format!("object {oid} for {path} is not a blob"));
        }
        let full = self.root.join(path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        if mode == 0o120000 {
            #[cfg(unix)]
            {
                let _ = fs::remove_file(&full);
                std::os::unix::fs::symlink(String::from_utf8_lossy(&data).as_ref(), &full)
                    .map_err(|e| format!("symlink {}: {e}", full.display()))?;
                return Ok(data.len() as u64);
            }
        }
        fs::write(&full, &data).map_err(|e| format!("write {}: {e}", full.display()))?;
        set_file_executable(&full, mode == 0o100755);
        Ok(data.len() as u64)
    }

    pub fn checkout_files(
        &self,
        target: &BTreeMap<String, (u32, Oid)>,
        previous: &[IndexEntry],
    ) -> Result<Vec<IndexEntry>, String> {
        let mut new_paths = BTreeSet::new();
        for path in target.keys() {
            new_paths.insert(path.clone());
        }
        for old in previous {
            if !new_paths.contains(&old.path) {
                let full = self.root.join(&old.path);
                let _ = fs::remove_file(&full);
                if let Some(parent) = full.parent() {
                    let _ = fs::remove_dir(parent);
                }
            }
        }
        let mut entries = Vec::with_capacity(target.len());
        for (path, (mode, oid)) in target {
            let size = self.write_worktree_file(path, *mode, *oid)?;
            let full = self.root.join(path);
            let stat = file_stat(&full).unwrap_or_default();
            entries.push(IndexEntry::new(path.clone(), *oid, *mode, size as u32, stat));
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        self.write_index(&entries)?;
        Ok(entries)
    }

    // ---------- gc / geometric maintenance ----------

    pub fn gc(&self, options: &GcOptions) -> Result<GcOutcome, String> {
        if (options.aggressive || options.full) && !options.force_full_repack {
            return Err(
                "full repack refused: base packs are immutable; pass --force-full-repack explicitly"
                    .to_string(),
            );
        }
        let (packs, mut stats) = self.list_pack_summaries()?;
        let loose = self.list_loose_objects();
        let loose_count = loose.len() as u64;
        let plan = if options.force_full_repack {
            GeometricPlan {
                factor: options.geometric_factor.max(2),
                loose_count,
                absorb: packs.clone(),
                untouched_base: Vec::new(),
            }
        } else {
            plan_geometric_repack(loose_count, &packs, options.geometric_factor.max(2))
        };
        let packs_before = packs.len();
        if plan.is_noop() {
            let (remaining, _) = self.list_pack_summaries()?;
            return Ok(GcOutcome {
                plan: Some(plan),
                new_pack: None,
                merged_objects: 0,
                loose_removed: 0,
                packs_before,
                packs_after: remaining.len(),
                stats,
                remaining_packs: remaining,
            });
        }

        // Snapshot untouched base pack metadata; the hard invariant requires
        // these remain byte-for-byte, mtime, and inode identical.
        let untouched_before: Vec<UntouchedSnapshot> = plan
            .untouched_base
            .iter()
            .map(|p| snapshot_untouched(&p.pack_path, &p.idx_path))
            .collect::<Result<Vec<_>, _>>()?;

        let mut merged: BTreeMap<Oid, (ObjectKind, Vec<u8>)> = BTreeMap::new();
        for pack in &plan.absorb {
            let mut reader = PackReader::open(&pack.pack_path, &pack.idx_path, self.cache_mib)?;
            let objs = reader.all_objects()?;
            add_stats(&mut stats, &reader.telemetry());
            for (oid, kind, data) in objs {
                merged.entry(oid).or_insert((kind, data));
            }
        }
        for (oid, path) in &loose {
            let (kind, data) = self.read_loose_object_path(path)?;
            merged.entry(*oid).or_insert((kind, data));
        }
        let merged_objects = merged.len() as u64;
        let new_pack = if merged.is_empty() {
            None
        } else {
            let objects: Vec<(Oid, ObjectKind, Vec<u8>)> = merged
                .into_iter()
                .map(|(oid, (kind, data))| (oid, kind, data))
                .collect();
            Some(write_pack(&self.pack_dir(), objects)?)
        };

        // Unlink ONLY absorbed packs and absorbed loose objects.
        let mut loose_removed = 0u64;
        if let Some(new_pack) = &new_pack {
            for pack in &plan.absorb {
                if new_pack.pack_path != pack.pack_path {
                    let _ = fs::remove_file(&pack.pack_path);
                }
                if new_pack.idx_path != pack.idx_path {
                    let _ = fs::remove_file(&pack.idx_path);
                }
                let _ = fs::remove_file(pack.pack_path.with_extension("rev"));
                let _ = fs::remove_file(pack.pack_path.with_extension("bitmap"));
            }
            for (_, path) in &loose {
                if fs::remove_file(path).is_ok() {
                    loose_removed += 1;
                }
                if let Some(parent) = path.parent() {
                    let _ = fs::remove_dir(parent);
                }
            }
        }

        // Verify untouched packs were never modified.
        for (snap, pack) in untouched_before.iter().zip(plan.untouched_base.iter()) {
            let now = snapshot_untouched(&pack.pack_path, &pack.idx_path)?;
            if now != *snap {
                return Err(format!(
                    "invariant violated: untouched base pack {} changed",
                    pack.pack_path.display()
                ));
            }
        }

        let (remaining, _) = self.list_pack_summaries()?;
        self.update_multi_pack_index(&remaining, &mut stats)?;
        Ok(GcOutcome {
            plan: Some(plan),
            new_pack,
            merged_objects,
            loose_removed,
            packs_before,
            packs_after: remaining.len(),
            stats,
            remaining_packs: remaining,
        })
    }

    pub fn update_multi_pack_index(
        &self,
        packs: &[PackSummary],
        stats: &mut CacheStats,
    ) -> Result<(), String> {
        let midx_path = self.pack_dir().join("multi-pack-index");
        if packs.len() < 2 {
            if midx_path.exists() {
                let _ = fs::remove_file(&midx_path);
            }
            return Ok(());
        }
        let mut names: Vec<(String, &PackSummary)> = packs
            .iter()
            .map(|p| {
                let name = format!("pack-{}.idx", p.hash);
                (name, p)
            })
            .collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        let mut all: BTreeMap<Oid, (u32, u64)> = BTreeMap::new();
        for (pack_id, (_, summary)) in names.iter().enumerate() {
            let mut index = crate::pack::PackIndex::open(&summary.idx_path, self.cache_mib)?;
            let entries = index.entries()?;
            add_stats(stats, &index.telemetry());
            for (oid, offset) in entries {
                all.entry(oid).or_insert((pack_id as u32, offset));
            }
        }
        let mut pnam = Vec::new();
        for (name, _) in &names {
            pnam.extend_from_slice(name.as_bytes());
            pnam.push(0);
        }
        while pnam.len() % 4 != 0 {
            pnam.push(0);
        }
        let count = all.len();
        let mut oidf = Vec::with_capacity(1024);
        let mut fan = [0u32; 256];
        for oid in all.keys() {
            for f in &mut fan[oid.0[0] as usize..] {
                *f += 1;
            }
        }
        for v in fan {
            oidf.extend_from_slice(&v.to_be_bytes());
        }
        let mut oidl = Vec::with_capacity(count * 20);
        let mut ooff = Vec::with_capacity(count * 8);
        for (oid, (pack_id, offset)) in &all {
            if *offset >= 0x8000_0000 {
                return Err("multi-pack-index large offset not supported".to_string());
            }
            oidl.extend_from_slice(&oid.0);
            ooff.extend_from_slice(&pack_id.to_be_bytes());
            ooff.extend_from_slice(&(*offset as u32).to_be_bytes());
        }
        let header_len = 12usize;
        let chunk_table_len = (4 + 1) * 12;
        let pnam_off = header_len + chunk_table_len;
        let oidf_off = pnam_off + pnam.len();
        let oidl_off = oidf_off + oidf.len();
        let ooff_off = oidl_off + oidl.len();
        let end_off = ooff_off + ooff.len();
        let mut out = Vec::with_capacity(end_off + 20);
        out.extend_from_slice(b"MIDX");
        out.push(1);
        out.push(1);
        out.push(4);
        out.push(0);
        out.extend_from_slice(&(names.len() as u32).to_be_bytes());
        let chunks: [(&[u8; 4], usize); 4] = [
            (b"PNAM", pnam_off),
            (b"OIDF", oidf_off),
            (b"OIDL", oidl_off),
            (b"OOFF", ooff_off),
        ];
        for (id, off) in chunks {
            out.extend_from_slice(id);
            out.extend_from_slice(&(off as u64).to_be_bytes());
        }
        out.extend_from_slice(&[0u8; 4]);
        out.extend_from_slice(&(end_off as u64).to_be_bytes());
        out.extend_from_slice(&pnam);
        out.extend_from_slice(&oidf);
        out.extend_from_slice(&oidl);
        out.extend_from_slice(&ooff);
        let sum = sha1_bytes(&out);
        out.extend_from_slice(&sum);
        Self::atomic_write(&midx_path, &out)?;
        Ok(())
    }

    // ---------- config / identity ----------

    pub fn config_value(&self, section: &str, key: &str) -> Option<String> {
        let text = fs::read_to_string(self.common_dir().join("config")).ok()?;
        let mut in_section = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                in_section = trimmed[1..trimmed.len() - 1]
                    .split_whitespace()
                    .next()
                    .map(|s| s.eq_ignore_ascii_case(section))
                    .unwrap_or(false);
                continue;
            }
            if in_section {
                if let Some((k, v)) = trimmed.split_once('=') {
                    if k.trim().eq_ignore_ascii_case(key) {
                        return Some(v.trim().to_string());
                    }
                }
            }
        }
        None
    }

    pub fn set_config_value(&self, section: &str, key: &str, value: &str) -> Result<(), String> {
        let path = self.common_dir().join("config");
        let text = fs::read_to_string(&path).unwrap_or_default();
        let mut lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
        let header = format!("[{section}]");
        let mut section_start = None;
        let mut section_end = lines.len();
        for (i, line) in lines.iter().enumerate() {
            if line.trim().starts_with('[') && line.trim().ends_with(']') {
                if section_start.is_some() {
                    section_end = i;
                    break;
                }
                if line.trim().eq_ignore_ascii_case(&header) {
                    section_start = Some(i);
                }
            }
        }
        if let Some(start) = section_start {
            for line in lines.iter_mut().take(section_end).skip(start + 1) {
                if let Some((k, _)) = line.trim().split_once('=') {
                    if k.trim().eq_ignore_ascii_case(key) {
                        *line = format!("\t{key} = {value}");
                        return Self::atomic_write(&path, (lines.join("\n") + "\n").as_bytes());
                    }
                }
            }
            lines.insert(start + 1, format!("\t{key} = {value}"));
        } else {
            lines.push(header);
            lines.push(format!("\t{key} = {value}"));
        }
        Self::atomic_write(&path, (lines.join("\n") + "\n").as_bytes())
    }

    pub fn remote_url(&self, remote: &str) -> Option<String> {
        let text = fs::read_to_string(self.common_dir().join("config")).ok()?;
        let header = format!("[remote \"{remote}\"]");
        let mut in_section = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_section = trimmed.eq_ignore_ascii_case(&header);
                continue;
            }
            if in_section {
                if let Some((k, v)) = trimmed.split_once('=') {
                    if k.trim().eq_ignore_ascii_case("url") {
                        return Some(v.trim().to_string());
                    }
                }
            }
        }
        None
    }

    // ---------- local object transfer ----------

    /// Copy loose objects and immutable pack files from another git dir into
    /// this repository, never overwriting or rewriting existing bases.
    pub fn import_objects_from_git_dir(&self, src_git_dir: &Path) -> Result<usize, String> {
        let src_objects = src_git_dir.join("objects");
        let dst_objects = self.objects_dir();
        fs::create_dir_all(dst_objects.join("pack"))
            .map_err(|e| format!("create dest objects: {e}"))?;
        let mut copied = 0usize;
        if let Ok(rd) = fs::read_dir(&src_objects) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    if name.len() == 2 && name.bytes().all(|b| b.is_ascii_hexdigit()) {
                        let inner = dst_objects.join(name);
                        fs::create_dir_all(&inner)
                            .map_err(|e| format!("create {}: {e}", inner.display()))?;
                        if let Ok(rd2) = fs::read_dir(&p) {
                            for e2 in rd2.flatten() {
                                let src_file = e2.path();
                                let Some(fname) = src_file.file_name() else {
                                    continue;
                                };
                                let dst_file = inner.join(fname);
                                if !dst_file.exists() && src_file.is_file() {
                                    fs::copy(&src_file, &dst_file)
                                        .map_err(|e| format!("copy {}: {e}", src_file.display()))?;
                                    copied += 1;
                                }
                            }
                        }
                    } else if name == "pack" {
                        let dst_pack = dst_objects.join("pack");
                        fs::create_dir_all(&dst_pack)
                            .map_err(|e| format!("create {}: {e}", dst_pack.display()))?;
                        if let Ok(rd2) = fs::read_dir(&p) {
                            for e2 in rd2.flatten() {
                                let src_file = e2.path();
                                let Some(fname) = src_file.file_name().and_then(|s| s.to_str())
                                else {
                                    continue;
                                };
                                let take = fname.starts_with("pack-")
                                    && (fname.ends_with(".pack") || fname.ends_with(".idx"));
                                if !take || !src_file.is_file() {
                                    continue;
                                }
                                let dst_file = dst_pack.join(fname);
                                if !dst_file.exists() {
                                    fs::copy(&src_file, &dst_file)
                                        .map_err(|e| format!("copy {}: {e}", src_file.display()))?;
                                    copied += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(copied)
    }
}

fn set_file_executable(path: &Path, executable: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            let mut perms = meta.permissions();
            let mode = if executable { 0o755 } else { 0o644 };
            perms.set_mode(mode);
            let _ = fs::set_permissions(path, perms);
        }
    }
    #[cfg(not(unix))]
    {
        use std::os::r9::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            let mut perms = meta.permissions();
            perms.set_mode(if executable { 0o755 } else { 0o644 });
            let _ = fs::set_permissions(path, perms);
        }
    }
    #[cfg(windows)]
    {
        let _ = (path, executable);
    }
}

fn collect_ref_names(base: &Path, dir: &Path, out: &mut BTreeSet<String>) -> Result<(), String> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return Ok(()),
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            collect_ref_names(base, &p, out)?;
        } else if p.is_file() {
            let rel = p
                .strip_prefix(base)
                .map_err(|_| "ref path outside base".to_string())?;
            let name = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.insert(name);
        }
    }
    Ok(())
}

fn add_stats(total: &mut CacheStats, s: &CacheStats) {
    total.hits += s.hits;
    total.misses += s.misses;
    total.evictions += s.evictions;
    total.pages_resident += s.pages_resident;
    total.capacity_pages = total.capacity_pages.max(s.capacity_pages);
    total.page_size = s.page_size;
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UntouchedSnapshot {
    pack_len: u64,
    idx_len: u64,
    pack_mtime: Option<SystemTime>,
    idx_mtime: Option<SystemTime>,
    #[cfg(unix)]
    pack_ino: u64,
    #[cfg(unix)]
    idx_ino: u64,
}

fn snapshot_untouched(pack: &Path, idx: &Path) -> Result<UntouchedSnapshot, String> {
    let pm = fs::metadata(pack).map_err(|e| format!("stat {}: {e}", pack.display()))?;
    let im = fs::metadata(idx).map_err(|e| format!("stat {}: {e}", idx.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(UntouchedSnapshot {
            pack_len: pm.len(),
            idx_len: im.len(),
            pack_mtime: pm.modified().ok(),
            idx_mtime: im.modified().ok(),
            pack_ino: pm.ino(),
            idx_ino: im.ino(),
        })
    }
    #[cfg(not(unix))]
    {
        Ok(UntouchedSnapshot {
            pack_len: pm.len(),
            idx_len: im.len(),
            pack_mtime: pm.modified().ok(),
            idx_mtime: im.modified().ok(),
        })
    }
}

/// Free-function helper used by maintenance tests: pack all loose objects in
/// `repo_root` into one fresh pack and return its hash.
pub fn pack_loose_objects(repo_root: &Path, cache_mib: u64) -> Result<Option<String>, String> {
    let repo = Repository::open_with_cache_mib(repo_root, cache_mib)?;
    Ok(repo.pack_loose_into_new_pack()?.map(|r| r.hash))
}

pub fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    Repository::atomic_write(path, bytes)
}
