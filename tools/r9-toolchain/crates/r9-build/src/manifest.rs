//! Cargo manifest parsing, workspace discovery, vendored registry resolution
//! and dependency graph preparation.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::toml::{self, Table, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError(pub String);

impl ManifestError {
    pub fn new(message: impl Into<String>) -> Self {
        ManifestError(message.into())
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ManifestError {}

fn error<T>(message: impl Into<String>) -> Result<T, ManifestError> {
    Err(ManifestError::new(message))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PackageId {
    pub name: String,
    pub version: String,
    pub source: String,
}

impl PackageId {
    pub fn short(&self) -> String {
        format!("{}@{}", self.name, self.version)
    }
}

impl fmt::Display for PackageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{} ({})", self.name, self.version, self.source)
    }
}

#[derive(Debug, Clone)]
pub struct PackageMeta {
    pub name: String,
    pub version: String,
    pub edition: String,
    pub version_inherited: bool,
    pub edition_inherited: bool,
    pub autolib: bool,
    pub autobins: bool,
    pub build_script: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct LibTarget {
    pub name: String,
    pub path: PathBuf,
    pub proc_macro: bool,
    pub crate_types: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BinTarget {
    pub name: String,
    pub crate_name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetKind {
    Lib,
    ProcMacro,
    Bin,
}

impl TargetKind {
    pub fn label(self) -> &'static str {
        match self {
            TargetKind::Lib => "lib",
            TargetKind::ProcMacro => "proc-macro",
            TargetKind::Bin => "bin",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BuildTarget {
    pub kind: TargetKind,
    pub name: String,
    pub crate_name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profile {
    pub opt_level: Option<String>,
    pub debug: Option<String>,
    pub panic: Option<String>,
    pub lto: Option<String>,
    pub strip: Option<String>,
    pub codegen_units: Option<u32>,
    pub overflow_checks: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct Dependency {
    pub key: String,
    pub package: String,
    pub version: Option<String>,
    pub path: Option<PathBuf>,
    pub features: Vec<String>,
    pub default_features: bool,
    pub default_features_explicit: bool,
    pub optional: bool,
    pub workspace: bool,
    pub git: Option<String>,
    pub renamed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceMeta {
    pub members: Vec<String>,
    pub exclude: Vec<String>,
    pub default_members: Vec<String>,
    pub dependencies: BTreeMap<String, Dependency>,
    pub package_version: Option<String>,
    pub package_edition: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Manifest {
    pub path: PathBuf,
    pub dir: PathBuf,
    pub package: Option<PackageMeta>,
    pub workspace: Option<WorkspaceMeta>,
    pub dependencies: BTreeMap<String, Dependency>,
    pub target_dependencies: BTreeMap<String, BTreeMap<String, Dependency>>,
    pub features: BTreeMap<String, Vec<String>>,
    pub lib: Option<LibTarget>,
    pub bins: Vec<BinTarget>,
    pub profiles: BTreeMap<String, Profile>,
    pub patches: BTreeMap<String, BTreeMap<String, Dependency>>,
}

#[derive(Debug, Clone)]
pub struct ResolvedDependency {
    pub key: String,
    pub package_id: PackageId,
    pub features: Vec<String>,
    pub default_features: bool,
    pub optional: bool,
    pub renamed: bool,
}

#[derive(Debug, Clone)]
pub struct Package {
    pub id: PackageId,
    pub manifest: Manifest,
    pub dir: PathBuf,
    pub is_workspace_member: bool,
    pub is_vendor: bool,
    pub checksum_file: Option<PathBuf>,
    pub dependencies: BTreeMap<String, ResolvedDependency>,
}

impl Package {
    pub fn targets(&self) -> Vec<BuildTarget> {
        let mut targets = Vec::new();
        if let Some(lib) = &self.manifest.lib {
            targets.push(BuildTarget {
                kind: if lib.proc_macro { TargetKind::ProcMacro } else { TargetKind::Lib },
                name: lib.name.clone(),
                crate_name: lib.name.clone(),
                path: lib.path.clone(),
            });
        }
        for bin in &self.manifest.bins {
            targets.push(BuildTarget {
                kind: TargetKind::Bin,
                name: bin.name.clone(),
                crate_name: bin.crate_name.clone(),
                path: bin.path.clone(),
            });
        }
        targets
    }

    pub fn lib_target(&self) -> Option<BuildTarget> {
        self.manifest.lib.as_ref().map(|lib| BuildTarget {
            kind: if lib.proc_macro { TargetKind::ProcMacro } else { TargetKind::Lib },
            name: lib.name.clone(),
            crate_name: lib.name.clone(),
            path: lib.path.clone(),
        })
    }

    pub fn edition(&self) -> &str {
        self.manifest.package.as_ref().map_or("2015", |p| p.edition.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct CfgContext {
    pub target_os: String,
    pub target_arch: String,
    pub target_family: String,
    pub target_pointer_width: String,
    pub target: Option<String>,
}

impl CfgContext {
    pub fn host() -> Self {
        let target_os = std::env::consts::OS.to_string();
        let target_arch = match std::env::consts::ARCH {
            "x86_64" => "x86_64".to_string(),
            "aarch64" => "aarch64".to_string(),
            other => other.to_string(),
        };
        let target_family =
            if matches!(target_os.as_str(), "linux" | "macos" | "freebsd" | "netbsd" | "openbsd") {
                "unix".to_string()
            } else {
                String::new()
            };
        CfgContext {
            target_os,
            target_arch,
            target_family,
            target_pointer_width: "64".to_string(),
            target: None,
        }
    }

    pub fn for_target(target: Option<&str>) -> Self {
        let Some(target) = target else {
            return Self::host();
        };
        let mut ctx = Self::host();
        ctx.target = Some(target.to_string());
        let haystack = if Path::new(target).is_file() {
            format!("{target}\n{}", fs::read_to_string(target).unwrap_or_default())
        } else {
            target.to_string()
        };
        let lower = haystack.to_lowercase();
        if lower.contains("r9") {
            ctx.target_os = "r9".to_string();
            ctx.target_family = String::new();
        } else if lower.contains("unknown-none") || lower.contains("-none") {
            ctx.target_os = "none".to_string();
            ctx.target_family = String::new();
        }
        if lower.contains("aarch64") {
            ctx.target_arch = "aarch64".to_string();
        } else if lower.contains("x86_64") || lower.contains("x86-64") {
            ctx.target_arch = "x86_64".to_string();
        }
        ctx
    }
}

pub struct WorkspaceLoad {
    pub root_manifest_path: PathBuf,
    pub root_dir: PathBuf,
    pub workspace_manifest: Manifest,
    pub packages: BTreeMap<PackageId, Package>,
    pub members: BTreeMap<String, PackageId>,
    pub member_ids: Vec<PackageId>,
    pub default_member_ids: Vec<PackageId>,
    pub initial_package: Option<PackageId>,
    pub cfg: CfgContext,
}

pub struct Workspace;

impl Workspace {
    pub fn load(
        manifest_path: &Path,
        vendor_dirs: &[PathBuf],
    ) -> Result<WorkspaceLoad, ManifestError> {
        Self::load_for_target(manifest_path, vendor_dirs, None)
    }

    pub fn load_for_target(
        manifest_path: &Path,
        vendor_dirs: &[PathBuf],
        target: Option<&str>,
    ) -> Result<WorkspaceLoad, ManifestError> {
        let manifest_path = absolute_file(manifest_path)?;
        let initial = parse_manifest(&manifest_path)?;
        let root_path = find_workspace_root(&manifest_path, &initial)?;
        let mut root_manifest =
            if root_path == manifest_path { initial.clone() } else { parse_manifest(&root_path)? };
        let root_ws_meta = root_manifest.workspace.clone();
        resolve_inheritance(&mut root_manifest, root_ws_meta.as_ref())?;
        let root_dir = root_manifest.dir.clone();
        let ws = root_manifest.workspace.clone().unwrap_or_default();
        let cfg = CfgContext::for_target(target);

        let mut member_dirs = expand_patterns(&ws.members, &root_dir, &ws.exclude)?;
        if root_manifest.package.is_some() {
            let rel = String::new();
            if !is_excluded(&rel, &ws.exclude) && !member_dirs.contains(&root_dir) {
                member_dirs.push(root_dir.clone());
            }
        }
        if member_dirs.is_empty() {
            return error(format!(
                "workspace {} has no members and no root package",
                root_manifest.path.display()
            ));
        }
        member_dirs.sort();
        member_dirs.dedup();

        let vendor_dirs: Vec<PathBuf> = vendor_dirs.iter().map(|dir| absolutize_cwd(dir)).collect();
        let mut packages: BTreeMap<PackageId, Package> = BTreeMap::new();
        let mut queue: VecDeque<PackageId> = VecDeque::new();
        let mut member_paths: BTreeSet<PathBuf> = BTreeSet::new();
        let mut initial_package = None;
        let initial_dir = manifest_path.parent().map(canonical_path).unwrap_or_default();

        for dir in &member_dirs {
            let manifest_file = dir.join("Cargo.toml");
            let mut manifest = if dir == &root_dir {
                root_manifest.clone()
            } else {
                parse_manifest(&manifest_file)?
            };
            if dir != &root_dir {
                resolve_inheritance(&mut manifest, root_manifest.workspace.as_ref())?;
            }
            let Some(meta) = manifest.package.clone() else {
                return error(format!(
                    "workspace member {} has no [package] section",
                    dir.display()
                ));
            };
            check_build_script(&meta, dir)?;
            let id = package_id(&meta, dir);
            if dir == &initial_dir && initial.package.is_some() {
                initial_package = Some(id.clone());
            }
            member_paths.insert(dir.clone());
            if packages.contains_key(&id) {
                return error(format!("duplicate workspace package {}", id));
            }
            packages.insert(
                id.clone(),
                Package {
                    id: id.clone(),
                    manifest,
                    dir: dir.clone(),
                    is_workspace_member: true,
                    is_vendor: false,
                    checksum_file: None,
                    dependencies: BTreeMap::new(),
                },
            );
            queue.push_back(id);
        }

        let patches = root_manifest.patches.clone();
        let mut vendor_cache: Option<Vec<VendorEntry>> = None;

        while let Some(id) = queue.pop_front() {
            let (pkg_dir, raw_deps, target_deps) = {
                let pkg = &packages[&id];
                (
                    pkg.dir.clone(),
                    pkg.manifest.dependencies.clone(),
                    pkg.manifest.target_dependencies.clone(),
                )
            };
            let mut merged = raw_deps;
            for (selector, deps) in &target_deps {
                if target_selector_active(selector, &cfg) {
                    for (key, dep) in deps {
                        merged.insert(key.clone(), dep.clone());
                    }
                }
            }
            let mut resolved = BTreeMap::new();
            for (key, dep) in &merged {
                let mut dep = dep.clone();
                if dep.workspace {
                    let ws_dep = root_manifest
                        .workspace
                        .as_ref()
                        .and_then(|ws| ws.dependencies.get(key))
                        .ok_or_else(|| {
                            ManifestError::new(format!(
                                "package {id} uses workspace dependency `{key}` but [workspace.dependencies] lacks it"
                            ))
                        })?;
                    dep = merge_workspace_dep(&dep, ws_dep);
                }
                if let Some(git) = &dep.git {
                    return error(format!(
                        "git dependency `{key}` ({git}) is not supported: r9-build is offline-first; use path or --vendor-dir"
                    ));
                }
                let (dep_dir, is_vendor, checksum_file) = if let Some(path) = &dep.path {
                    let dir = canonical_existing_dir(path, &pkg_dir, &key)?;
                    (dir, false, None)
                } else if let Some(req) = &dep.version {
                    if let Some(patch_path) = lookup_patch(&patches, &dep.package) {
                        let dir = canonical_existing_dir(&patch_path, &root_dir, &key)?;
                        (dir, false, None)
                    } else {
                        let entries = match &vendor_cache {
                            Some(entries) => entries,
                            None => {
                                let scanned = scan_vendor(&vendor_dirs)?;
                                vendor_cache = Some(scanned);
                                vendor_cache.as_ref().unwrap()
                            }
                        };
                        let entry = select_vendor(entries, &dep.package, req, &vendor_dirs)?;
                        (entry.dir.clone(), true, entry.checksum.clone())
                    }
                } else {
                    return error(format!(
                        "dependency `{key}` of {} has neither `path` nor `version`",
                        id.short()
                    ));
                };
                let mut dep_manifest = if dep_dir == root_dir {
                    root_manifest.clone()
                } else if let Some(existing) = packages.values().find(|p| p.dir == dep_dir) {
                    existing.manifest.clone()
                } else {
                    parse_manifest(&dep_dir.join("Cargo.toml"))?
                };
                if dep_dir != root_dir {
                    resolve_inheritance(&mut dep_manifest, root_manifest.workspace.as_ref())?;
                }
                let Some(dep_meta) = dep_manifest.package.clone() else {
                    return error(format!(
                        "dependency `{key}` at {} has no [package] section",
                        dep_dir.display()
                    ));
                };
                if dep_meta.name != dep.package {
                    return error(format!(
                        "dependency `{key}` expects package `{}` but {} is `{}`",
                        dep.package,
                        dep_dir.display(),
                        dep_meta.name
                    ));
                }
                check_build_script(&dep_meta, &dep_dir)?;
                let dep_id = package_id(&dep_meta, &dep_dir);
                if !packages.contains_key(&dep_id) {
                    let is_member = member_paths.contains(&dep_dir);
                    packages.insert(
                        dep_id.clone(),
                        Package {
                            id: dep_id.clone(),
                            manifest: dep_manifest,
                            dir: dep_dir.clone(),
                            is_workspace_member: is_member,
                            is_vendor,
                            checksum_file,
                            dependencies: BTreeMap::new(),
                        },
                    );
                    queue.push_back(dep_id.clone());
                }
                resolved.insert(
                    key.clone(),
                    ResolvedDependency {
                        key: key.clone(),
                        package_id: dep_id,
                        features: dep.features.clone(),
                        default_features: dep.default_features,
                        optional: dep.optional,
                        renamed: dep.renamed,
                    },
                );
            }
            packages.get_mut(&id).unwrap().dependencies = resolved;
        }

        let mut members = BTreeMap::new();
        let mut member_ids = Vec::new();
        for pkg in packages.values() {
            if pkg.is_workspace_member {
                let name = pkg.id.name.clone();
                if let Some(prev) = members.get(&name) {
                    if prev != &pkg.id {
                        return error(format!(
                            "duplicate workspace member package `{name}`: {} and {}",
                            packages[prev].dir.display(),
                            pkg.dir.display()
                        ));
                    }
                }
                members.insert(name, pkg.id.clone());
                member_ids.push(pkg.id.clone());
            }
        }
        member_ids.sort();
        let default_member_ids = if ws.default_members.is_empty() {
            member_ids.clone()
        } else {
            let dirs = expand_patterns(&ws.default_members, &root_dir, &ws.exclude)?;
            let ids: Vec<PackageId> =
                member_ids.iter().filter(|id| dirs.contains(&packages[id].dir)).cloned().collect();
            if ids.is_empty() {
                return error("workspace default-members matched no packages");
            }
            ids
        };

        if root_manifest.package.is_some()
            && initial_package.is_none()
            && root_path == manifest_path
        {
            if let Some(pkg) = packages.values().find(|p| p.dir == root_dir) {
                initial_package = Some(pkg.id.clone());
            }
        }

        Ok(WorkspaceLoad {
            root_manifest_path: root_manifest.path.clone(),
            root_dir,
            workspace_manifest: root_manifest,
            packages,
            members,
            member_ids,
            default_member_ids,
            initial_package,
            cfg,
        })
    }
}

fn resolve_inheritance(
    manifest: &mut Manifest,
    workspace: Option<&WorkspaceMeta>,
) -> Result<(), ManifestError> {
    let Some(pkg) = manifest.package.as_mut() else {
        return Ok(());
    };
    if pkg.version_inherited {
        let version = workspace.and_then(|ws| ws.package_version.clone()).ok_or_else(|| {
            ManifestError::new(format!(
                "{}: package.version.workspace = true but [workspace.package] version is missing",
                manifest.path.display()
            ))
        })?;
        pkg.version = version;
        pkg.version_inherited = false;
    }
    if pkg.edition_inherited {
        let edition = workspace.and_then(|ws| ws.package_edition.clone()).ok_or_else(|| {
            ManifestError::new(format!(
                "{}: package.edition.workspace = true but [workspace.package] edition is missing",
                manifest.path.display()
            ))
        })?;
        pkg.edition = edition;
        pkg.edition_inherited = false;
    }
    Ok(())
}

fn check_build_script(meta: &PackageMeta, dir: &Path) -> Result<(), ManifestError> {
    if let Some(script) = &meta.build_script {
        return error(format!(
            "package `{}` at {} uses a build script ({}); build scripts are not supported by r9-build",
            meta.name,
            dir.display(),
            script.display()
        ));
    }
    Ok(())
}

fn merge_workspace_dep(local: &Dependency, ws: &Dependency) -> Dependency {
    let mut merged = ws.clone();
    merged.key = local.key.clone();
    merged.optional = local.optional || ws.optional;
    merged.workspace = false;
    if local.default_features_explicit {
        merged.default_features = local.default_features;
        merged.default_features_explicit = true;
    }
    for feature in &local.features {
        if !merged.features.contains(feature) {
            merged.features.push(feature.clone());
        }
    }
    if local.path.is_some() {
        merged.path = local.path.clone();
    }
    if local.version.is_some() {
        merged.version = local.version.clone();
    }
    if local.git.is_some() {
        merged.git = local.git.clone();
    }
    if local.renamed {
        merged.package = local.package.clone();
        merged.renamed = true;
    }
    merged
}

fn find_workspace_root(manifest_path: &Path, initial: &Manifest) -> Result<PathBuf, ManifestError> {
    if initial.workspace.is_some() {
        return Ok(manifest_path.to_path_buf());
    }
    if initial.package.is_none() {
        return error(format!("{} has neither [package] nor [workspace]", manifest_path.display()));
    }
    let initial_dir = manifest_path.parent().unwrap_or(Path::new("."));
    let mut dir = initial_dir.parent();
    while let Some(ancestor) = dir {
        let candidate = ancestor.join("Cargo.toml");
        if candidate.is_file() {
            if let Ok(manifest) = parse_manifest(&candidate) {
                if let Some(ws) = &manifest.workspace {
                    let rel = initial_dir
                        .strip_prefix(ancestor)
                        .ok()
                        .map(path_to_slash)
                        .unwrap_or_default();
                    let excluded = is_excluded(&rel, &ws.exclude);
                    let listed = ws.members.is_empty()
                        || ws.members.iter().any(|pattern| glob_match(pattern, &rel));
                    if !excluded && listed {
                        return Ok(candidate);
                    }
                }
            }
        }
        dir = ancestor.parent();
    }
    Ok(manifest_path.to_path_buf())
}

fn path_to_slash(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn is_excluded(rel: &str, exclude: &[String]) -> bool {
    exclude.iter().any(|pattern| {
        let pattern = pattern.trim_start_matches("./").trim_end_matches('/');
        if pattern.is_empty() {
            false
        } else if pattern.contains(['*', '?', '[']) {
            glob_match(pattern, rel)
        } else {
            rel == pattern || rel.starts_with(&format!("{pattern}/"))
        }
    })
}

fn expand_patterns(
    patterns: &[String],
    root_dir: &Path,
    exclude: &[String],
) -> Result<Vec<PathBuf>, ManifestError> {
    let mut out = Vec::new();
    for raw in patterns {
        let pattern = raw.trim().trim_start_matches("./").trim_end_matches('/');
        if pattern.is_empty() {
            continue;
        }
        if pattern.contains(['*', '?', '[']) {
            let prefix: Vec<&str> = pattern
                .split('/')
                .take_while(|segment| !segment.contains(['*', '?', '[']))
                .collect();
            let base = if prefix.is_empty() {
                root_dir.to_path_buf()
            } else {
                root_dir.join(prefix.join("/"))
            };
            let mut candidates = Vec::new();
            collect_cargo_dirs(&base, &mut candidates)?;
            for dir in candidates {
                let rel = dir.strip_prefix(root_dir).map(path_to_slash).unwrap_or_default();
                if glob_match(pattern, &rel) && !is_excluded(&rel, exclude) {
                    out.push(canonical_path(&dir));
                }
            }
        } else {
            let dir = root_dir.join(pattern);
            if !dir.join("Cargo.toml").is_file() {
                return error(format!("workspace member path {} has no Cargo.toml", dir.display()));
            }
            let rel = dir.strip_prefix(root_dir).map(path_to_slash).unwrap_or_default();
            if !is_excluded(&rel, exclude) {
                out.push(canonical_path(&dir));
            }
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn collect_cargo_dirs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), ManifestError> {
    if !dir.is_dir() {
        return Ok(());
    }
    if dir.join("Cargo.toml").is_file() {
        out.push(dir.to_path_buf());
    }
    let entries = fs::read_dir(dir)
        .map_err(|e| ManifestError::new(format!("cannot read {}: {e}", dir.display())))?;
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    for sub in dirs {
        collect_cargo_dirs(&sub, out)?;
    }
    Ok(())
}

pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_go(&p, &t)
}

fn glob_go(p: &[char], t: &[char]) -> bool {
    if p.is_empty() {
        return t.is_empty();
    }
    if p.len() >= 2 && p[0] == '*' && p[1] == '*' {
        if glob_go(&p[2..], t) {
            return true;
        }
        if !t.is_empty() {
            return glob_go(p, &t[1..]);
        }
        return false;
    }
    match p[0] {
        '*' => {
            if glob_go(&p[1..], t) {
                return true;
            }
            if !t.is_empty() && t[0] != '/' {
                return glob_go(p, &t[1..]);
            }
            false
        }
        '?' => !t.is_empty() && t[0] != '/' && glob_go(&p[1..], &t[1..]),
        other => !t.is_empty() && t[0] == other && glob_go(&p[1..], &t[1..]),
    }
}

fn absolute_file(path: &Path) -> Result<PathBuf, ManifestError> {
    let abs = absolutize_cwd(path);
    if !abs.is_file() {
        return error(format!("manifest not found: {}", abs.display()));
    }
    Ok(fs::canonicalize(&abs).unwrap_or(abs))
}

fn absolutize_cwd(path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize_path(path)
    } else {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        normalize_path(&cwd.join(path))
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(component.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn canonical_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| normalize_path(path))
}

fn canonical_existing_dir(path: &Path, base: &Path, key: &str) -> Result<PathBuf, ManifestError> {
    let resolved =
        if path.is_absolute() { normalize_path(path) } else { normalize_path(&base.join(path)) };
    if !resolved.is_dir() {
        return error(format!("dependency `{key}` path {} does not exist", resolved.display()));
    }
    if !resolved.join("Cargo.toml").is_file() {
        return error(format!("dependency `{key}` path {} has no Cargo.toml", resolved.display()));
    }
    Ok(canonical_path(&resolved))
}

fn package_id(meta: &PackageMeta, dir: &Path) -> PackageId {
    PackageId {
        name: meta.name.clone(),
        version: meta.version.clone(),
        source: dir.display().to_string(),
    }
}

#[derive(Debug, Clone)]
struct VendorEntry {
    dir: PathBuf,
    name: String,
    version: String,
    checksum: Option<PathBuf>,
}

fn scan_vendor(vendor_dirs: &[PathBuf]) -> Result<Vec<VendorEntry>, ManifestError> {
    let mut entries = Vec::new();
    for vendor_dir in vendor_dirs {
        if !vendor_dir.is_dir() {
            return error(format!("vendor directory does not exist: {}", vendor_dir.display()));
        }
        let read = fs::read_dir(vendor_dir).map_err(|e| {
            ManifestError::new(format!("cannot read vendor dir {}: {e}", vendor_dir.display()))
        })?;
        let mut dirs = Vec::new();
        for entry in read.flatten() {
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                dirs.push(entry.path());
            }
        }
        dirs.sort();
        for dir in dirs {
            let manifest_path = dir.join("Cargo.toml");
            if !manifest_path.is_file() {
                continue;
            }
            let Ok(text) = fs::read_to_string(&manifest_path) else {
                continue;
            };
            let Ok(table) = toml::parse(&text) else {
                continue;
            };
            let Some(pkg) = table.get("package").and_then(Value::as_table) else {
                continue;
            };
            let Some(name) = pkg.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(version) = pkg.get("version").and_then(value_to_string) else {
                continue;
            };
            let checksum = dir.join(".cargo-checksum.json");
            let checksum = if checksum.is_file() { Some(checksum) } else { None };
            entries.push(VendorEntry {
                dir: canonical_path(&dir),
                name: name.to_string(),
                version,
                checksum,
            });
        }
    }
    Ok(entries)
}

fn select_vendor<'a>(
    entries: &'a [VendorEntry],
    package: &str,
    req: &str,
    vendor_dirs: &[PathBuf],
) -> Result<&'a VendorEntry, ManifestError> {
    let mut matches: Vec<&VendorEntry> =
        entries.iter().filter(|e| e.name == package && semver_matches(req, &e.version)).collect();
    if matches.is_empty() {
        let dirs: Vec<String> = vendor_dirs.iter().map(|d| d.display().to_string()).collect();
        return error(format!(
            "vendored crate `{package}` satisfying `{req}` not found in [{}]",
            dirs.join(", ")
        ));
    }
    matches.sort_by(|a, b| {
        let av = parse_semver(&a.version).ok();
        let bv = parse_semver(&b.version).ok();
        av.cmp(&bv).then_with(|| a.dir.cmp(&b.dir))
    });
    Ok(matches.last().unwrap())
}

fn lookup_patch(
    patches: &BTreeMap<String, BTreeMap<String, Dependency>>,
    package: &str,
) -> Option<PathBuf> {
    for table in patches.values() {
        if let Some(dep) = table.get(package) {
            if let Some(path) = &dep.path {
                return Some(path.clone());
            }
        }
    }
    None
}

pub fn parse_manifest(path: &Path) -> Result<Manifest, ManifestError> {
    let abs = absolute_file(path)?;
    let dir = canonical_path(abs.parent().unwrap_or(Path::new(".")));
    let text = fs::read_to_string(&abs)
        .map_err(|e| ManifestError::new(format!("cannot read {}: {e}", abs.display())))?;
    parse_manifest_str(&abs, &dir, &text)
}

pub fn parse_manifest_str(path: &Path, dir: &Path, text: &str) -> Result<Manifest, ManifestError> {
    let root =
        toml::parse(text).map_err(|e| ManifestError::new(format!("{}: {e}", path.display())))?;

    let package = match root.get("package").and_then(Value::as_table) {
        Some(table) => Some(parse_package(table, dir, path)?),
        None => None,
    };

    let workspace = root
        .get("workspace")
        .and_then(Value::as_table)
        .map(|table| parse_workspace(table, dir))
        .transpose()?;

    let dependencies = match root.get("dependencies").and_then(Value::as_table) {
        Some(table) => parse_deps_table(table, dir)?,
        None => BTreeMap::new(),
    };

    let mut target_dependencies = BTreeMap::new();
    if let Some(target_table) = root.get("target").and_then(Value::as_table) {
        for (selector, value) in target_table {
            if let Some(inner) = value.as_table() {
                if let Some(deps) = inner.get("dependencies").and_then(Value::as_table) {
                    target_dependencies.insert(selector.clone(), parse_deps_table(deps, dir)?);
                }
            }
        }
    }

    let mut features = BTreeMap::new();
    if let Some(table) = root.get("features").and_then(Value::as_table) {
        for (name, value) in table {
            let items = value
                .as_array()
                .ok_or_else(|| ManifestError::new(format!("feature `{name}` must be an array")))?;
            let mut list = Vec::new();
            for item in items {
                let s = item.as_str().ok_or_else(|| {
                    ManifestError::new(format!("feature `{name}` entries must be strings"))
                })?;
                list.push(s.to_string());
            }
            features.insert(name.clone(), list);
        }
    }

    let mut profiles = BTreeMap::new();
    if let Some(table) = root.get("profile").and_then(Value::as_table) {
        for (name, value) in table {
            if let Some(inner) = value.as_table() {
                profiles.insert(name.clone(), parse_profile(inner));
            }
        }
    }

    let mut patches = BTreeMap::new();
    if let Some(table) = root.get("patch").and_then(Value::as_table) {
        for (source, value) in table {
            if let Some(inner) = value.as_table() {
                patches.insert(source.clone(), parse_deps_table(inner, dir)?);
            }
        }
    }

    let lib = parse_lib(&root, package.as_ref(), dir)?;
    let bins = parse_bins(&root, package.as_ref(), dir)?;

    Ok(Manifest {
        path: path.to_path_buf(),
        dir: dir.to_path_buf(),
        package,
        workspace,
        dependencies,
        target_dependencies,
        features,
        lib,
        bins,
        profiles,
        patches,
    })
}

fn parse_package(table: &Table, dir: &Path, path: &Path) -> Result<PackageMeta, ManifestError> {
    let name = table
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| ManifestError::new(format!("{}: [package] lacks `name`", path.display())))?
        .to_string();
    let (version, version_inherited) = match table.get("version") {
        None => ("0.0.0".to_string(), false),
        Some(Value::Table(t)) if t.get("workspace").and_then(Value::as_bool) == Some(true) => {
            (String::new(), true)
        }
        Some(v) => (
            value_to_string(v).ok_or_else(|| {
                ManifestError::new(format!("{}: invalid [package] version", path.display()))
            })?,
            false,
        ),
    };
    let (edition, edition_inherited) = match table.get("edition") {
        None => ("2015".to_string(), false),
        Some(Value::Table(t)) if t.get("workspace").and_then(Value::as_bool) == Some(true) => {
            (String::new(), true)
        }
        Some(v) => (
            value_to_string(v).ok_or_else(|| {
                ManifestError::new(format!("{}: invalid [package] edition", path.display()))
            })?,
            false,
        ),
    };
    let autolib = table.get("autolib").and_then(Value::as_bool).unwrap_or(true);
    let autobins = table.get("autobins").and_then(Value::as_bool).unwrap_or(true);
    let build_script = match table.get("build") {
        Some(Value::Bool(false)) => None,
        Some(Value::Bool(true)) => Some(dir.join("build.rs")),
        Some(Value::String(s)) => Some(normalize_path(&dir.join(s))),
        Some(Value::Table(_)) => {
            return error(format!(
                "{}: [package] build = {{ workspace = true }} is not supported",
                path.display()
            ));
        }
        Some(_) => return error(format!("{}: invalid [package] build value", path.display())),
        None => {
            let default_build = dir.join("build.rs");
            if default_build.is_file() { Some(default_build) } else { None }
        }
    };
    Ok(PackageMeta {
        name,
        version,
        edition,
        version_inherited,
        edition_inherited,
        autolib,
        autobins,
        build_script,
    })
}

fn parse_workspace(table: &Table, dir: &Path) -> Result<WorkspaceMeta, ManifestError> {
    let string_list = |key: &str| -> Result<Vec<String>, ManifestError> {
        match table.get(key) {
            None => Ok(Vec::new()),
            Some(Value::Array(items)) => {
                let mut list = Vec::new();
                for item in items {
                    let s = item.as_str().ok_or_else(|| {
                        ManifestError::new(format!("[workspace] `{key}` entries must be strings"))
                    })?;
                    list.push(s.to_string());
                }
                Ok(list)
            }
            Some(_) => error(format!("[workspace] `{key}` must be an array")),
        }
    };
    let members = string_list("members")?;
    let exclude = string_list("exclude")?;
    let default_members = string_list("default-members")?;
    let dependencies = match table.get("dependencies").and_then(Value::as_table) {
        Some(deps) => parse_deps_table(deps, dir)?,
        None => BTreeMap::new(),
    };
    let package = table.get("package").and_then(Value::as_table);
    let package_version = package.and_then(|p| p.get("version")).and_then(value_to_string);
    let package_edition = package.and_then(|p| p.get("edition")).and_then(value_to_string);
    Ok(WorkspaceMeta {
        members,
        exclude,
        default_members,
        dependencies,
        package_version,
        package_edition,
    })
}

fn parse_lib(
    root: &Table,
    package: Option<&PackageMeta>,
    dir: &Path,
) -> Result<Option<LibTarget>, ManifestError> {
    let Some(pkg) = package else {
        return Ok(None);
    };
    if let Some(table) = root.get("lib").and_then(Value::as_table) {
        let name = table
            .get("name")
            .and_then(Value::as_str)
            .map(normalize_crate_name)
            .unwrap_or_else(|| normalize_crate_name(&pkg.name));
        let path = table
            .get("path")
            .and_then(Value::as_str)
            .map(|s| normalize_path(&dir.join(s)))
            .unwrap_or_else(|| dir.join("src/lib.rs"));
        let crate_types = match table.get("crate-type") {
            Some(Value::Array(items)) => {
                let mut list = Vec::new();
                for item in items {
                    let s = item.as_str().ok_or_else(|| {
                        ManifestError::new("lib crate-type entries must be strings")
                    })?;
                    list.push(s.to_string());
                }
                if list.is_empty() { vec!["lib".to_string()] } else { list }
            }
            Some(_) => return error("lib crate-type must be an array"),
            None => vec!["lib".to_string()],
        };
        let proc_macro = table.get("proc-macro").and_then(Value::as_bool).unwrap_or(false)
            || crate_types.iter().any(|t| t == "proc-macro");
        Ok(Some(LibTarget { name, path, proc_macro, crate_types }))
    } else if pkg.autolib && dir.join("src/lib.rs").is_file() {
        Ok(Some(LibTarget {
            name: normalize_crate_name(&pkg.name),
            path: dir.join("src/lib.rs"),
            proc_macro: false,
            crate_types: vec!["lib".to_string()],
        }))
    } else {
        Ok(None)
    }
}

fn parse_bins(
    root: &Table,
    package: Option<&PackageMeta>,
    dir: &Path,
) -> Result<Vec<BinTarget>, ManifestError> {
    let Some(pkg) = package else {
        return Ok(Vec::new());
    };
    let mut bins: Vec<BinTarget> = Vec::new();
    let mut explicit_paths = BTreeSet::new();
    if let Some(value) = root.get("bin") {
        let entries = value
            .as_array()
            .ok_or_else(|| ManifestError::new("[[bin]] must be an array of tables"))?;
        for entry in entries {
            let table = entry
                .as_table()
                .ok_or_else(|| ManifestError::new("[[bin]] entry must be a table"))?;
            let name = table
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| ManifestError::new("[[bin]] entry lacks `name`"))?
                .to_string();
            let path = match table.get("path").and_then(Value::as_str) {
                Some(path) => normalize_path(&dir.join(path)),
                None => default_bin_path(dir, &pkg.name, &name),
            };
            if bins.iter().any(|b| b.name == name) {
                return error(format!("duplicate binary target `{name}` in {}", dir.display()));
            }
            explicit_paths.insert(path.clone());
            bins.push(BinTarget { crate_name: normalize_crate_name(&name), name, path });
        }
    }
    if pkg.autobins {
        let main = dir.join("src/main.rs");
        if main.is_file()
            && !explicit_paths.contains(&main)
            && !bins.iter().any(|b| b.name == pkg.name)
        {
            bins.push(BinTarget {
                name: pkg.name.clone(),
                crate_name: normalize_crate_name(&pkg.name),
                path: main.clone(),
            });
            explicit_paths.insert(main);
        }
        let bin_dir = dir.join("src/bin");
        if bin_dir.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(&bin_dir)
                .map_err(|e| ManifestError::new(format!("cannot read {}: {e}", bin_dir.display())))?
                .flatten()
                .collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                let file_name = entry.file_name().to_string_lossy().into_owned();
                let target = if path.is_file()
                    && path.extension().and_then(|s| s.to_str()) == Some("rs")
                {
                    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
                    if stem.is_empty() { None } else { Some((stem, path)) }
                } else if path.is_dir() && path.join("main.rs").is_file() {
                    Some((file_name, path.join("main.rs")))
                } else {
                    None
                };
                let Some((name, path)) = target else { continue };
                if bins.iter().any(|b| b.name == name) || explicit_paths.contains(&path) {
                    continue;
                }
                explicit_paths.insert(path.clone());
                bins.push(BinTarget { crate_name: normalize_crate_name(&name), name, path });
            }
        }
    }
    bins.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(bins)
}

fn default_bin_path(dir: &Path, package_name: &str, bin_name: &str) -> PathBuf {
    let main = dir.join("src/main.rs");
    if bin_name == package_name && main.is_file() {
        return main;
    }
    let flat = dir.join("src/bin").join(format!("{bin_name}.rs"));
    if flat.is_file() {
        return flat;
    }
    let nested = dir.join("src/bin").join(bin_name).join("main.rs");
    if nested.is_file() {
        return nested;
    }
    if bin_name == package_name { main } else { flat }
}

fn normalize_crate_name(name: &str) -> String {
    name.replace('-', "_")
}

fn parse_deps_table(
    table: &Table,
    base: &Path,
) -> Result<BTreeMap<String, Dependency>, ManifestError> {
    let mut deps = BTreeMap::new();
    for (key, value) in table {
        let dep = parse_dep_entry(key, value, base)?;
        deps.insert(key.clone(), dep);
    }
    Ok(deps)
}

fn parse_dep_entry(key: &str, value: &Value, base: &Path) -> Result<Dependency, ManifestError> {
    match value {
        Value::String(version) => Ok(Dependency {
            key: key.to_string(),
            package: key.to_string(),
            version: Some(version.clone()),
            path: None,
            features: Vec::new(),
            default_features: true,
            default_features_explicit: false,
            optional: false,
            workspace: false,
            git: None,
            renamed: false,
        }),
        Value::Table(table) => {
            let package = table.get("package").and_then(Value::as_str).unwrap_or(key).to_string();
            let version = table.get("version").and_then(value_to_string);
            let path =
                table.get("path").and_then(Value::as_str).map(|p| normalize_path(&base.join(p)));
            let git = table.get("git").and_then(Value::as_str).map(str::to_string);
            let features = match table.get("features") {
                Some(Value::Array(items)) => {
                    let mut list = Vec::new();
                    for item in items {
                        let s = item.as_str().ok_or_else(|| {
                            ManifestError::new(format!(
                                "dependency `{key}` features must be strings"
                            ))
                        })?;
                        list.push(s.to_string());
                    }
                    list
                }
                Some(_) => return error(format!("dependency `{key}` features must be an array")),
                None => Vec::new(),
            };
            let df_value = table.get("default-features");
            let default_features_explicit = df_value.is_some();
            let default_features = df_value.and_then(Value::as_bool).unwrap_or(true);
            let optional = table.get("optional").and_then(Value::as_bool).unwrap_or(false);
            let workspace = table.get("workspace").and_then(Value::as_bool).unwrap_or(false);
            let renamed = package != key;
            Ok(Dependency {
                key: key.to_string(),
                package,
                version,
                path,
                features,
                default_features,
                default_features_explicit,
                optional,
                workspace,
                git,
                renamed,
            })
        }
        _ => error(format!("dependency `{key}` must be a string or table")),
    }
}

fn parse_profile(table: &Table) -> Profile {
    let mut profile = Profile::default();
    if let Some(v) = table.get("opt-level") {
        profile.opt_level = match v {
            Value::String(s) => Some(s.clone()),
            Value::Integer(i) => Some(i.to_string()),
            _ => None,
        };
    }
    if let Some(v) = table.get("debug") {
        profile.debug = match v {
            Value::Bool(true) => Some("2".to_string()),
            Value::Bool(false) => Some("0".to_string()),
            Value::Integer(i) => Some(i.to_string()),
            Value::String(s) => Some(s.clone()),
            _ => None,
        };
    }
    if let Some(v) = table.get("panic").and_then(Value::as_str) {
        profile.panic = Some(v.to_string());
    }
    if let Some(v) = table.get("lto") {
        profile.lto = match v {
            Value::Bool(true) => Some("fat".to_string()),
            Value::Bool(false) => Some("off".to_string()),
            Value::String(s) => Some(s.clone()),
            _ => None,
        };
    }
    if let Some(v) = table.get("strip") {
        profile.strip = match v {
            Value::Bool(true) => Some("symbols".to_string()),
            Value::Bool(false) => Some("none".to_string()),
            Value::String(s) => Some(s.clone()),
            _ => None,
        };
    }
    if let Some(i) = table.get("codegen-units").and_then(Value::as_int) {
        if i > 0 {
            profile.codegen_units = Some(i as u32);
        }
    }
    if let Some(b) = table.get("overflow-checks").and_then(Value::as_bool) {
        profile.overflow_checks = Some(b);
    }
    profile
}

fn value_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Integer(i) => Some(i.to_string()),
        _ => None,
    }
}

fn target_selector_active(selector: &str, cfg: &CfgContext) -> bool {
    let selector = selector.trim();
    if let Some(inner) = selector.strip_prefix("cfg(").and_then(|s| s.strip_suffix(')')) {
        return cfg_expr_matches(inner, cfg);
    }
    cfg.target.as_deref() == Some(selector)
}

fn cfg_expr_matches(expr: &str, cfg: &CfgContext) -> bool {
    let mut parser = CfgParser { input: expr, pos: 0, cfg };
    let value = parser.parse_pred();
    value.unwrap_or(false)
}

struct CfgParser<'a> {
    input: &'a str,
    pos: usize,
    cfg: &'a CfgContext,
}

impl<'a> CfgParser<'a> {
    fn bytes(&self) -> &[u8] {
        self.input.as_bytes()
    }

    fn skip_ws(&mut self) {
        while matches!(self.bytes().get(self.pos), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes().get(self.pos).copied()
    }

    fn read_ident(&mut self) -> Option<String> {
        self.skip_ws();
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start { None } else { Some(self.input[start..self.pos].to_string()) }
    }

    fn parse_string(&mut self) -> Option<String> {
        self.skip_ws();
        if self.peek() != Some(b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == b'"' {
                return Some(out);
            }
            if b == b'\\' {
                let esc = self.peek()?;
                self.pos += 1;
                out.push(esc as char);
            } else {
                out.push(b as char);
            }
        }
        None
    }

    fn parse_pred(&mut self) -> Option<bool> {
        let ident = self.read_ident()?;
        self.skip_ws();
        if self.peek() == Some(b'(') {
            self.pos += 1;
            let mut values = Vec::new();
            loop {
                self.skip_ws();
                if self.peek() == Some(b')') {
                    self.pos += 1;
                    break;
                }
                values.push(self.parse_pred()?);
                self.skip_ws();
                match self.peek() {
                    Some(b',') => self.pos += 1,
                    Some(b')') => {
                        self.pos += 1;
                        break;
                    }
                    _ => return None,
                }
            }
            return match ident.as_str() {
                "all" => Some(values.into_iter().all(|v| v)),
                "any" => Some(values.into_iter().any(|v| v)),
                "not" => Some(!values.first().copied().unwrap_or(false)),
                _ => Some(false),
            };
        }
        if self.peek() == Some(b'=') {
            self.pos += 1;
            let value = self.parse_string()?;
            return Some(match ident.as_str() {
                "target_os" => self.cfg.target_os == value,
                "target_arch" => self.cfg.target_arch == value,
                "target_family" => self.cfg.target_family == value,
                "target_pointer_width" => self.cfg.target_pointer_width == value,
                "target_endian" => value == "little",
                _ => false,
            });
        }
        Some(match ident.as_str() {
            "unix" => self.cfg.target_family == "unix",
            "windows" => self.cfg.target_family == "windows",
            "r9" => self.cfg.target_os == "r9",
            _ => false,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: String,
}

impl SemVer {
    fn new(major: u64, minor: u64, patch: u64) -> Self {
        SemVer { major, minor, patch, pre: String::new() }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| {
                if self.pre.is_empty() && other.pre.is_empty() {
                    std::cmp::Ordering::Equal
                } else if self.pre.is_empty() {
                    std::cmp::Ordering::Greater
                } else if other.pre.is_empty() {
                    std::cmp::Ordering::Less
                } else {
                    self.pre.cmp(&other.pre)
                }
            })
    }
}

fn parse_semver(text: &str) -> Result<SemVer, String> {
    let text = text.trim().trim_start_matches('=');
    let text = text.split('+').next().unwrap_or(text);
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, pre.to_string()),
        None => (text, String::new()),
    };
    let mut parts = core.split('.');
    let major = parts
        .next()
        .ok_or_else(|| format!("invalid version {text:?}"))?
        .parse::<u64>()
        .map_err(|_| format!("invalid version {text:?}"))?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().unwrap_or(0);
    let patch = parts.next().unwrap_or("0").parse::<u64>().unwrap_or(0);
    Ok(SemVer { major, minor, patch, pre })
}

pub fn semver_matches(req: &str, version: &str) -> bool {
    let Ok(candidate) = parse_semver(version) else {
        return false;
    };
    for comparator in req.split(',') {
        let comparator = comparator.trim();
        if comparator.is_empty() || comparator == "*" {
            continue;
        }
        if !match_comparator(comparator, &candidate) {
            return false;
        }
    }
    true
}

fn match_comparator(comparator: &str, candidate: &SemVer) -> bool {
    let (op, rest) = if let Some(rest) = comparator.strip_prefix(">=") {
        (">=", rest)
    } else if let Some(rest) = comparator.strip_prefix("<=") {
        ("<=", rest)
    } else if let Some(rest) = comparator.strip_prefix('>') {
        (">", rest)
    } else if let Some(rest) = comparator.strip_prefix('<') {
        ("<", rest)
    } else if let Some(rest) = comparator.strip_prefix('=') {
        ("=", rest)
    } else if let Some(rest) = comparator.strip_prefix('^') {
        ("^", rest)
    } else if let Some(rest) = comparator.strip_prefix('~') {
        ("~", rest)
    } else {
        ("^", comparator)
    };
    let rest = rest.trim();
    if rest == "*" {
        return true;
    }
    if rest.contains('*') {
        let parts: Vec<&str> = rest.split('.').collect();
        let nums: Vec<u64> = parts
            .iter()
            .take_while(|p| **p != "*")
            .map(|p| p.parse::<u64>().unwrap_or(u64::MAX))
            .collect();
        if nums.iter().any(|n| *n == u64::MAX) {
            return false;
        }
        if !nums.is_empty() && candidate.major != nums[0] {
            return false;
        }
        if nums.len() >= 2 && candidate.minor != nums[1] {
            return false;
        }
        if nums.len() >= 3 && candidate.patch != nums[2] {
            return false;
        }
        return true;
    }
    let core = rest.split('-').next().unwrap_or(rest);
    let parts: Vec<&str> = core.split('.').collect();
    let Ok(lower) = parse_semver(rest) else {
        return false;
    };
    let parts_len = parts.len();
    match op {
        ">=" => candidate >= &lower,
        "<=" => candidate <= &lower,
        ">" => candidate > &lower,
        "<" => candidate < &lower,
        "=" => {
            if parts_len == 1 {
                candidate.major == lower.major
            } else if parts_len == 2 {
                candidate.major == lower.major && candidate.minor == lower.minor
            } else {
                candidate.major == lower.major
                    && candidate.minor == lower.minor
                    && candidate.patch == lower.patch
                    && candidate.pre == lower.pre
            }
        }
        "^" => {
            let upper = if lower.major > 0 {
                SemVer::new(lower.major + 1, 0, 0)
            } else if parts_len == 1 {
                SemVer::new(1, 0, 0)
            } else if lower.minor > 0 {
                SemVer::new(0, lower.minor + 1, 0)
            } else if parts_len >= 3 {
                SemVer::new(0, 0, lower.patch + 1)
            } else {
                SemVer::new(0, 1, 0)
            };
            candidate >= &lower && candidate < &upper
        }
        "~" => {
            let upper = if parts_len <= 1 {
                SemVer::new(lower.major + 1, 0, 0)
            } else {
                SemVer::new(lower.major, lower.minor + 1, 0)
            };
            candidate >= &lower && candidate < &upper
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir()
            .join(format!("r9-build-manifest-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn semver_requirements() {
        assert!(semver_matches("1.2", "1.2.3"));
        assert!(semver_matches("^1", "1.9.0"));
        assert!(!semver_matches("^1", "2.0.0"));
        assert!(semver_matches("0.2", "0.2.9"));
        assert!(!semver_matches("0.2", "0.3.0"));
        assert!(semver_matches("=1.9.2", "1.9.2"));
        assert!(!semver_matches("=1.9.2", "1.9.3"));
        assert!(semver_matches(">=1.0, <2.0", "1.5.0"));
        assert!(semver_matches("1.*", "1.5.0"));
        assert!(!semver_matches("1.*", "2.0.0"));
        assert!(semver_matches_ok("~1.2.3", "1.2.9"));
        assert!(!semver_matches("~1.2.3", "1.3.0"));
    }

    fn semver_matches_ok(req: &str, version: &str) -> bool {
        semver_matches(req, version)
    }

    #[test]
    fn cfg_selectors() {
        let r9 = CfgContext::for_target(Some("aarch64-unknown-r9"));
        assert!(cfg_expr_matches("target_os = \"r9\"", &r9));
        assert!(!cfg_expr_matches("not(target_os = \"r9\")", &r9));
        assert!(cfg_expr_matches("any(unix, target_os = \"r9\")", &r9));
        let host = CfgContext::host();
        assert_eq!(cfg_expr_matches("unix", &host), cfg!(unix));
    }

    #[test]
    fn parses_manifest_and_discovers_targets() {
        let dir = temp_dir("parse");
        fs::create_dir_all(dir.join("src/bin")).unwrap();
        fs::write(dir.join("src/lib.rs"), "").unwrap();
        fs::write(dir.join("src/main.rs"), "").unwrap();
        fs::write(dir.join("src/bin/tool.rs"), "").unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            r#"
[package]
name = "my-pkg"
version = "0.2.0"
edition = "2024"

[dependencies]
dep = { path = "../dep", features = ["x"], optional = true }

[features]
default = ["dep"]
extra = ["dep/y"]

[profile.dev]
opt-level = 1
panic = "abort"
"#,
        )
        .unwrap();
        let manifest = parse_manifest(&dir.join("Cargo.toml")).unwrap();
        assert_eq!(manifest.package.as_ref().unwrap().name, "my-pkg");
        assert_eq!(manifest.lib.as_ref().unwrap().name, "my_pkg");
        assert_eq!(manifest.bins.len(), 2);
        assert!(manifest.bins.iter().any(|b| b.name == "my-pkg"));
        assert!(manifest.bins.iter().any(|b| b.name == "tool"));
        assert_eq!(manifest.dependencies["dep"].features, vec!["x"]);
        assert_eq!(manifest.features["extra"], vec!["dep/y"]);
        assert_eq!(manifest.profiles["dev"].opt_level.as_deref(), Some("1"));
        assert_eq!(manifest.profiles["dev"].panic.as_deref(), Some("abort"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn loads_workspace_members_and_vendor_crate() {
        let root = temp_dir("ws");
        let member = root.join("crates/app");
        fs::create_dir_all(member.join("src")).unwrap();
        fs::write(member.join("src/main.rs"), "fn main(){}").unwrap();
        fs::write(
            member.join("Cargo.toml"),
            r#"
[package]
name = "app"
version = "0.1.0"
edition = "2021"

[dependencies]
vendored = "0.1"
"#,
        )
        .unwrap();
        let vendor = root.join("vendor");
        let vcrate = vendor.join("vendored-0.1.2");
        fs::create_dir_all(vcrate.join("src")).unwrap();
        fs::write(vcrate.join("src/lib.rs"), "pub fn v(){}").unwrap();
        fs::write(
            vcrate.join("Cargo.toml"),
            "[package]\nname = \"vendored\"\nversion = \"0.1.2\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"crates/*\"]\n").unwrap();
        let ws = Workspace::load(&root.join("Cargo.toml"), &[vendor]).unwrap();
        assert_eq!(ws.member_ids.len(), 1);
        assert!(ws.packages.values().any(|p| p.is_vendor && p.id.name == "vendored"));
        let app_id = ws.members["app"].clone();
        assert_eq!(ws.packages[&app_id].dependencies["vendored"].package_id.name, "vendored");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn glob_matching() {
        assert!(glob_match("crates/*", "crates/app"));
        assert!(!glob_match("crates/*", "crates/app/sub"));
        assert!(glob_match("crates/**", "crates/app/sub"));
        assert!(glob_match("a?c", "abc"));
    }

    #[test]
    fn resolves_workspace_package_inheritance() {
        let root = temp_dir("inherit");
        let member = root.join("app");
        fs::create_dir_all(member.join("src")).unwrap();
        fs::write(member.join("src/main.rs"), "fn main(){}").unwrap();
        fs::write(
            member.join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion.workspace = true\nedition.workspace = true\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"app\"]\n\n[workspace.package]\nversion = \"0.3.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        let ws = Workspace::load(&root.join("Cargo.toml"), &[]).unwrap();
        let app = &ws.packages[&ws.members["app"]];
        assert_eq!(app.id.version, "0.3.0");
        assert_eq!(app.edition(), "2024");
        fs::remove_dir_all(&root).unwrap();
    }
}
