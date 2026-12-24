#![forbid(unsafe_code)]

//! Transactional factory reset: pre-erasure staging verification, full NVRAM
//! erasure, real partition-table/Fossil/Venti formatting, root wipe and
//! uninstalled-root seeding, plus the activation-time promotion marker.
//!
//! The normal non-destructive `install`, `switch`, and `rollback` commands
//! never enter this module.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use r9_nixcfg::schema::{NodeSpec, UnlockPolicy};
use r9_nixcfg::{EvaluatedGeneration, MemoryLoader, NixValue, StdFsLoader, evaluate_node_config};
use r9_pkgstore::{
    PkgArch, PkgIndex, ResolvedGenerationPackages, SourceTree, blake3_hash, blake3_hex,
    decode_hex32, encode_hex, public_key_from_seed, resolve_generation_packages,
};

use crate::extents::BoardExtents;
use crate::generation::{
    GenerationRoot, Manifest, compile_units_with_packages, generation_number,
};
use crate::gpt::write_gpt_preserving;
use crate::nvram::{
    BlockStore, NVRAM_REGION_LEN, VaultError, erase_nvram, read_latest_vault_record,
};
use crate::partition::{
    DiskLayout, format_layout, plan_disk_layout, plan_disk_layout_with_extents,
    validate_layout_for_node, wipe_disk_except_boot, wipe_disk_preserving,
    write_plan9_partition_table,
};
use crate::storage::{FactoryStorage, HostStorage, ResetStage};
use crate::supervisor::{StatusReport, validate_argv_bound};

pub const PKGS_VERIFIED_HEADER: &str = "# r9-install pkgs.verified v1";
pub const RESET_STATE_REL: &str = "cfg/r9/installer/factory-reset.state";
pub const INSTALL_COMPLETE_REL: &str = "cfg/r9/install-complete";
pub const INSTALL_COMPLETE_HEADER: &str = "R9INSTALL01";

/// Paths preserved across the root wipe: the separate installer boot assets
/// and the `gen-0000` recovery environment.  A stage directory under the
/// target root's `tmp/` is preserved transiently until seeding copies its
/// verified content, then removed.
pub const PRESERVED_ROOT_PATHS: &[&str] = &[
    "n/9fat",
    "boot",
    "adm/timezone",
    "amd64",
    "arm64",
    "riscv64",
    "cfg/r9/installer",
    "cfg/r9/generations/gen-0000",
    "lib/install-base",
    "lib/namespace",
    "rc/lib/rcmain",
    "rc/bin/r9-bootstrap",
    "rc/bin/termrc",
    "rc/bin/cpurc",
];

/// Minimal target-root directory skeleton seeded after the wipe.
pub const SEED_ROOT_DIRS: &[&str] = &[
    "adm",
    "adm/timezone",
    "bin",
    "boot",
    "cfg",
    "cfg/r9",
    "cfg/r9/generations",
    "cfg/r9/installer",
    "cfg/r9/pkgs-store",
    "dev",
    "env",
    "fd",
    "lib",
    "mnt",
    "n",
    "n/9fat",
    "n/dom",
    "net",
    "proc",
    "rc",
    "rc/bin",
    "rc/lib",
    "root",
    "srv",
    "sys",
    "sys/log",
    "tmp",
    "usr",
    "usr/glenda",
];

#[derive(Clone, Debug)]
pub struct FactoryResetRequest {
    pub stage_dir: PathBuf,
    pub config: Option<PathBuf>,
    pub root: PathBuf,
    pub disk: Option<String>,
    pub nvram: Option<String>,
    pub pkg_pubkey: Option<String>,
    pub arch: String,
    pub yes: bool,
    pub reboot: bool,
}

#[derive(Clone, Debug)]
pub struct FactoryResetReport {
    pub sysname: String,
    pub domain: String,
    pub digest: String,
    pub package_count: usize,
    pub stage_dir: PathBuf,
    pub root: PathBuf,
    pub disk: Option<String>,
    pub partitions: Vec<String>,
    pub nvram_erased: bool,
    pub seeded: bool,
    pub reboot_requested: bool,
}

pub fn report_lines(report: &FactoryResetReport) -> Vec<String> {
    let mut lines = vec![
        format!(
            "factory-reset validated sysname={} domain={} digest={} packages={} stage={}",
            report.sysname,
            report.domain,
            report.digest,
            report.package_count,
            report.stage_dir.display()
        ),
        format!(
            "factory-reset erased nvram={} root={}",
            if report.nvram_erased { "erased" } else { "ram-ephemeral" },
            report.root.display()
        ),
    ];
    if let Some(disk) = &report.disk {
        lines.push(format!(
            "factory-reset formatted disk={disk} partitions={}",
            report.partitions.join(",")
        ));
    }
    lines.push(format!(
        "factory-reset seeded root={} current=absent install-complete=absent state=pending",
        report.root.display()
    ));
    lines.push(format!(
        "factory-reset reboot={} gen-0000=recovery",
        if report.reboot_requested { "requested" } else { "deferred" }
    ));
    lines
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestPackage {
    pub layer: String,
    pub name: String,
    pub version: String,
    pub score_hex: String,
    pub tree_root: String,
}

impl ManifestPackage {
    pub fn line(&self) -> String {
        format!(
            "package={}\t{}\t{}\t{}\t{}",
            self.layer, self.name, self.version, self.score_hex, self.tree_root
        )
    }
}

fn manifest_package(layer: String, pkg: &r9_pkgstore::ResolvedPackage) -> ManifestPackage {
    let tree_root = if pkg.layer == "source" {
        pkg.tree_root.clone()
    } else if pkg.tree_root.is_empty() {
        "-".to_owned()
    } else {
        pkg.tree_root.clone()
    };
    ManifestPackage {
        layer,
        name: pkg.name.clone(),
        version: pkg.version.clone(),
        score_hex: pkg.score_hex(),
        tree_root,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PkgsVerified {
    pub arch: PkgArch,
    pub index_blake3: String,
    pub index_pubkey: String,
    pub packages: Vec<ManifestPackage>,
}

/// Parses the frozen pre-erasure `pkgs.verified` manifest strictly.
pub fn parse_pkgs_verified(text: &str) -> Result<PkgsVerified, String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.first().copied() != Some(PKGS_VERIFIED_HEADER) {
        return Err(format!(
            "pkgs.verified: first line must be '{PKGS_VERIFIED_HEADER}'"
        ));
    }
    if lines.len() < 4 {
        return Err("pkgs.verified: truncated manifest header".to_owned());
    }
    let arch_text = lines[1]
        .strip_prefix("arch=")
        .ok_or("pkgs.verified: missing arch=<amd64|arm64|riscv64>")?;
    let arch = PkgArch::parse(arch_text)
        .ok_or_else(|| format!("pkgs.verified: unknown arch '{arch_text}'"))?;
    let index_blake3 = lines[2]
        .strip_prefix("index_blake3=")
        .ok_or("pkgs.verified: missing index_blake3=<64hex>")?;
    let index_blake3 = canonical_hex32(index_blake3, "index_blake3")?;
    let index_pubkey = lines[3]
        .strip_prefix("index_pubkey=")
        .ok_or("pkgs.verified: missing index_pubkey=<64hex>")?;
    let index_pubkey = canonical_hex32(index_pubkey, "index_pubkey")?;

    let mut packages: Vec<ManifestPackage> = Vec::new();
    let mut previous: Option<ManifestPackage> = None;
    for (line_number, line) in lines.iter().enumerate().skip(4) {
        let body = line
            .strip_prefix("package=")
            .ok_or_else(|| format!("pkgs.verified:{}: expected package= line", line_number + 1))?;
        let fields: Vec<&str> = body.split('\t').collect();
        if fields.len() != 5 {
            return Err(format!(
                "pkgs.verified:{}: package line needs 5 tab-separated fields",
                line_number + 1
            ));
        }
        let layer = fields[0].to_owned();
        let name = fields[1].to_owned();
        let version = fields[2].to_owned();
        let score_hex = canonical_hex32(fields[3], "package score")?;
        let tree_root = if fields[4] == "-" {
            "-".to_owned()
        } else {
            canonical_hex32(fields[4], "package tree_root")?
        };
        if layer.is_empty()
            || name.is_empty()
            || version.is_empty()
            || layer.chars().any(char::is_whitespace)
            || name.chars().any(char::is_whitespace)
            || version.chars().any(char::is_whitespace)
        {
            return Err(format!("pkgs.verified:{}: malformed package identity", line_number + 1));
        }
        if layer == "source" && tree_root != score_hex {
            return Err(format!(
                "pkgs.verified:{}: source package {name} tree_root does not match score",
                line_number + 1
            ));
        }
        let package = ManifestPackage { layer, name, version, score_hex, tree_root };
        if let Some(prev) = &previous
            && prev.line() >= package.line()
        {
            return Err(format!(
                "pkgs.verified:{}: package lines are not sorted canonically",
                line_number + 1
            ));
        }
        previous = Some(package.clone());
        packages.push(package);
    }
    Ok(PkgsVerified { arch, index_blake3, index_pubkey, packages })
}

fn canonical_hex32(text: &str, field: &str) -> Result<String, String> {
    let bytes = decode_hex32(text).map_err(|_| format!("{field}: not 64 lowercase hex digits"))?;
    let canonical = encode_hex(&bytes);
    if canonical != text {
        return Err(format!("{field}: not canonical lowercase 64-hex"));
    }
    Ok(canonical)
}

#[derive(Clone, Debug)]
pub struct VerifiedPackage {
    pub manifest: ManifestPackage,
    pub is_source: bool,
}

#[derive(Clone, Debug)]
pub struct VerifiedStage {
    pub stage_dir: PathBuf,
    pub config_path: PathBuf,
    pub hardware_path: PathBuf,
    pub config_bytes: Vec<u8>,
    pub hardware_bytes: Vec<u8>,
    pub index_bytes: Vec<u8>,
    pub manifest_bytes: Vec<u8>,
    pub manifest: PkgsVerified,
    pub pkg_pubkey: [u8; 32],
    pub spec: NodeSpec,
    pub evaluated_digest: String,
    pub resolved: ResolvedGenerationPackages,
    pub packages: Vec<VerifiedPackage>,
    pub blob_scores: Vec<String>,
}

impl VerifiedStage {
    pub fn blob_path(&self, score_hex: &str) -> PathBuf {
        self.stage_dir.join("pkgs-store").join(score_hex)
    }
}

fn nix_attr<'a>(
    attrs: &'a BTreeMap<String, r9_nixcfg::AnnotatedValue>,
    key: &str,
) -> Option<&'a NixValue> {
    attrs.get(key).map(|annotated| &annotated.value)
}

fn extract_config_pkg_pubkey(raw: &NixValue) -> Option<String> {
    let NixValue::Attrs(top) = raw else {
        return None;
    };
    let system = match nix_attr(top, "system") {
        Some(NixValue::Attrs(map)) => Some(map),
        _ => None,
    };
    for map in [system, Some(top)].into_iter().flatten() {
        for key in ["pkgIndexPubkey", "pkg_index_pubkey"] {
            if let Some(NixValue::Str(value)) = nix_attr(map, key) {
                return Some(value.clone());
            }
        }
    }
    None
}

/// Chooses the trusted package-index key: explicit `--pkg-pubkey`, then
/// `system.pkgIndexPubkey` from the evaluated configuration (the raw
/// `NodeSpec` projection is consumed by generation.rs), then the existing
/// `mesh.authority.rootCaPub` / `mesh.join.rootCaPub` fallback.
pub fn trusted_pkg_pubkey(
    flag: Option<&str>,
    evaluated: &EvaluatedGeneration,
    spec: &NodeSpec,
) -> Result<[u8; 32], String> {
    if let Some(hex) = flag {
        let canonical = canonical_hex32(hex, "--pkg-pubkey")?;
        return decode_hex32(&canonical).map_err(|e| e.to_string());
    }
    if let Some(hex) = extract_config_pkg_pubkey(&evaluated.raw_merged) {
        let canonical = canonical_hex32(&hex, "system.pkgIndexPubkey")?;
        return decode_hex32(&canonical).map_err(|e| e.to_string());
    }
    let fallback = spec
        .authority
        .root_ca_pub
        .as_deref()
        .or(spec.join.root_ca_pub.as_deref())
        .ok_or(
            "package verification requires --pkg-pubkey, system.pkgIndexPubkey, or \
             mesh.authority.rootCaPub/mesh.join.rootCaPub",
        )?;
    let canonical = canonical_hex32(fallback, "rootCaPub")?;
    decode_hex32(&canonical).map_err(|e| e.to_string())
}

/// Validates and loads the complete stage before any destructive write.
pub fn verify_stage(
    stage_dir: &Path,
    config_path: Option<&Path>,
    arch: &str,
    pkg_pubkey_flag: Option<&str>,
) -> Result<VerifiedStage, String> {
    if !stage_dir.is_dir() {
        return Err(format!("stage directory {} is not readable", stage_dir.display()));
    }
    let config_path =
        config_path.map(Path::to_path_buf).unwrap_or_else(|| stage_dir.join("configuration.nix"));
    let hardware_path = stage_dir.join("hardware.nix");
    let config_bytes = fs::read(&config_path)
        .map_err(|e| format!("stage configuration {}: {e}", config_path.display()))?;
    let hardware_bytes = fs::read(&hardware_path)
        .map_err(|e| format!("stage missing hardware.nix at {}: {e}", hardware_path.display()))?;
    let config_text = std::str::from_utf8(&config_bytes)
        .map_err(|_| format!("{}: configuration is not UTF-8", config_path.display()))?;
    if config_text.trim().is_empty() {
        return Err(format!("{}: configuration is empty", config_path.display()));
    }
    let evaluated = evaluate_node_config(
        &StdFsLoader,
        config_path.to_str().ok_or("configuration path is not UTF-8")?,
        arch,
    )
    .map_err(|e| format!("stage configuration failed to evaluate: {e}"))?;
    let spec = evaluated.spec.clone();
    let node_arch = PkgArch::from_node_arch(spec.arch);

    let manifest_path = stage_dir.join("pkgs.verified");
    let manifest_bytes = fs::read(&manifest_path)
        .map_err(|e| format!("stage missing pkgs.verified manifest at {}: {e}", manifest_path.display()))?;
    let manifest_text = std::str::from_utf8(&manifest_bytes)
        .map_err(|_| "pkgs.verified: manifest is not UTF-8".to_owned())?;
    let manifest = parse_pkgs_verified(manifest_text)?;
    if manifest.arch != node_arch {
        return Err(format!(
            "pkgs.verified arch '{}' does not match node arch '{}'",
            manifest.arch.as_str(),
            node_arch.as_str()
        ));
    }

    let index_path = stage_dir.join("pkgs.idx");
    let index_bytes = fs::read(&index_path)
        .map_err(|e| format!("stage missing pkgs.idx at {}: {e}", index_path.display()))?;
    let index_text = std::str::from_utf8(&index_bytes)
        .map_err(|_| "pkgs.idx: index is not UTF-8".to_owned())?;
    let actual_index_blake3 = blake3_hex(&index_bytes);
    if actual_index_blake3 != manifest.index_blake3 {
        return Err(format!(
            "pkgs.verified index_blake3 {} does not match pkgs.idx digest {}",
            manifest.index_blake3, actual_index_blake3
        ));
    }
    let pkg_pubkey = trusted_pkg_pubkey(pkg_pubkey_flag, &evaluated, &spec)?;
    let trusted_hex = encode_hex(&pkg_pubkey);
    if manifest.index_pubkey != trusted_hex {
        return Err(format!(
            "pkgs.verified index_pubkey {} does not match trusted package key {trusted_hex}",
            manifest.index_pubkey
        ));
    }
    let index = PkgIndex::parse_unverified(index_text)
        .map_err(|e| format!("pkgs.idx parse: {e}"))?;
    index.verify(&pkg_pubkey).map_err(|e| format!("pkgs.idx signature: {e}"))?;
    if index.arch != node_arch {
        return Err(format!(
            "pkgs.idx arch '{}' does not match node arch '{}'",
            index.arch.as_str(),
            node_arch.as_str()
        ));
    }
    let resolved = resolve_generation_packages(&spec, &index)
        .map_err(|e| format!("package closure: {e}"))?;

    let mut expected_record: Vec<ManifestPackage> = Vec::new();
    for pkg in resolved.all_packages() {
        expected_record.push(manifest_package(pkg.layer.clone(), pkg));
    }
    expected_record.sort_by(|left, right| left.line().cmp(&right.line()));
    expected_record.dedup();
    let mut expected_requested: Vec<ManifestPackage> = Vec::new();
    for (layer, packages) in [
        ("initrd", &resolved.initrd),
        ("system", &resolved.system),
        ("source", &resolved.source),
    ] {
        for pkg in packages {
            expected_requested.push(manifest_package(layer.to_owned(), pkg));
        }
    }
    expected_requested.sort_by(|left, right| left.line().cmp(&right.line()));
    expected_requested.dedup();
    let mut manifest_packages = manifest.packages.clone();
    manifest_packages.sort_by(|left, right| left.line().cmp(&right.line()));
    if manifest_packages != expected_record && manifest_packages != expected_requested {
        let expected = &expected_record;
        let missing: Vec<String> = expected
            .iter()
            .filter(|pkg| !manifest_packages.contains(pkg))
            .map(ManifestPackage::line)
            .collect();
        let extra: Vec<String> = manifest_packages
            .iter()
            .filter(|pkg| !expected.contains(pkg))
            .map(ManifestPackage::line)
            .collect();
        return Err(format!(
            "pkgs.verified package closure does not match resolved generation packages \
             (missing: [{}], extra: [{}])",
            missing.join("; "),
            extra.join("; ")
        ));
    }

    let mut packages: Vec<VerifiedPackage> = Vec::new();
    let mut blob_scores: BTreeSet<String> = BTreeSet::new();
    let mut verified_blobs: BTreeMap<String, bool> = BTreeMap::new();
    for pkg in &manifest.packages {
        let is_source = pkg.layer == "source";
        let score_bytes =
            decode_hex32(&pkg.score_hex).map_err(|e| format!("package {}: {e}", pkg.name))?;
        let blob_path = stage_dir.join("pkgs-store").join(&pkg.score_hex);
        let bytes = fs::read(&blob_path).map_err(|e| {
            format!(
                "stage missing package blob {} for {} {}: {e}",
                pkg.score_hex, pkg.name, pkg.version
            )
        })?;
        let actual = blake3_hash(&bytes);
        if actual != score_bytes {
            return Err(format!(
                "package blob {} for {} {} has BLAKE3 {} (expected {})",
                pkg.score_hex,
                pkg.name,
                pkg.version,
                encode_hex(&actual),
                pkg.score_hex
            ));
        }
        if is_source {
            let tree = SourceTree::parse(&bytes).map_err(|e| {
                format!(
                    "source tree blob {} for {} {}: {e}",
                    pkg.score_hex, pkg.name, pkg.version
                )
            })?;
            if tree.root_hex() != pkg.tree_root || tree.root_hex() != pkg.score_hex {
                return Err(format!(
                    "source tree {} {} root {} does not match tree_root {} / score {}",
                    pkg.name,
                    pkg.version,
                    tree.root_hex(),
                    pkg.tree_root,
                    pkg.score_hex
                ));
            }
        }
        if !verified_blobs.contains_key(&pkg.score_hex) {
            verified_blobs.insert(pkg.score_hex.clone(), is_source);
            blob_scores.insert(pkg.score_hex.clone());
        }
        packages.push(VerifiedPackage { manifest: pkg.clone(), is_source });
    }

    let compiled = compile_units_with_packages(0, &evaluated, Some(&resolved))
        .map_err(|e| format!("generation compile: {e}"))?;
    for unit in &compiled.units {
        validate_argv_bound(unit).map_err(|e| format!("unit '{}' argv: {e}", unit.id))?;
    }

    Ok(VerifiedStage {
        stage_dir: stage_dir.to_path_buf(),
        config_path,
        hardware_path,
        config_bytes,
        hardware_bytes,
        index_bytes,
        manifest_bytes,
        manifest,
        pkg_pubkey,
        spec,
        evaluated_digest: evaluated.generation_blake3,
        resolved,
        packages,
        blob_scores: blob_scores.into_iter().collect(),
    })
}

struct DeviceBlockStore<'a> {
    storage: &'a mut dyn FactoryStorage,
    device: String,
}

impl BlockStore for DeviceBlockStore<'_> {
    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), VaultError> {
        self.storage
            .read_device(&self.device, offset, out)
            .map_err(VaultError::Io)
    }

    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), VaultError> {
        self.storage
            .write_device(&self.device, offset, data)
            .map_err(VaultError::Io)
    }

    fn sync(&mut self) -> Result<(), VaultError> {
        self.storage.sync_device(&self.device).map_err(VaultError::Io)
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() { PathBuf::from(".") } else { out }
}

fn stage_relative_to_root(stage_dir: &Path, root: &Path) -> Result<Option<String>, String> {
    let stage = normalize_lexical(stage_dir);
    let root = normalize_lexical(root);
    if stage == root {
        return Err("stage-dir must not be the target root itself".to_owned());
    }
    if root.starts_with(&stage) {
        return Err("stage-dir must not be an ancestor of the target root".to_owned());
    }
    let Ok(rel) = stage.strip_prefix(&root) else {
        return Ok(None);
    };
    let rel = rel.to_string_lossy().replace('\\', "/");
    if !(rel == "tmp" || rel.starts_with("tmp/")) {
        return Err(format!(
            "stage-dir {} is inside the target root; it must be outside or under {}",
            stage_dir.display(),
            root.join("tmp").display()
        ));
    }
    Ok(Some(rel))
}

fn validate_disk_layout_for_stage(
    storage: &mut dyn FactoryStorage,
    disk: &str,
    verified: &VerifiedStage,
    extents: Option<&BoardExtents>,
) -> Result<DiskLayout, String> {
    let total = storage.device_len(disk)?;
    let want_venti = verified.spec.services.venti.enable;
    let layout = match extents {
        Some(extents) => plan_disk_layout_with_extents(total, want_venti, true, extents)?,
        None => plan_disk_layout(total, want_venti, true),
    };
    validate_layout_for_node(&layout, want_venti, true)?;
    Ok(layout)
}

fn staged_mode(path: &Path, default: u32) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::symlink_metadata(path) {
            return meta.permissions().mode() & 0o777;
        }
    }
    let _ = path;
    default
}

fn copy_staged_tree(
    storage: &mut dyn FactoryStorage,
    root: &Path,
    source: &Path,
    rel: &str,
) -> Result<usize, String> {
    let meta = match fs::symlink_metadata(source) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(format!("stat {}: {error}", source.display())),
    };
    if meta.file_type().is_symlink() {
        return Err(format!("staged mesh path {} is a symlink", source.display()));
    }
    if meta.is_dir() {
        let mode = staged_mode(source, 0o700);
        if rel != "usr" {
            storage.create_root_dir(root, rel, mode)?;
        }
        let mut copied = 0;
        let entries = fs::read_dir(source)
            .map_err(|error| format!("read {}: {error}", source.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("read {}: {error}", source.display()))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "." || name == ".." || name.contains('/') {
                return Err(format!("unsafe staged mesh entry '{name}'"));
            }
            let child_rel = format!("{rel}/{name}");
            copied += copy_staged_tree(storage, root, &entry.path(), &child_rel)?;
        }
        Ok(copied)
    } else if meta.is_file() {
        let bytes = fs::read(source).map_err(|error| format!("read {}: {error}", source.display()))?;
        let mode = staged_mode(source, 0o600);
        storage.write_root_file(root, rel, &bytes, mode)?;
        Ok(1)
    } else {
        Err(format!("staged mesh path {} is not a regular file or directory", source.display()))
    }
}

/// Seeds new mesh identity material and the first-user vault staged by
/// `meshsetup` under the fresh stage directory. Only `adm/mesh` and `usr`
/// are carried; nothing is read from the old root.
fn seed_staged_mesh_state(
    storage: &mut dyn FactoryStorage,
    root: &Path,
    stage_dir: &Path,
) -> Result<usize, String> {
    let mut copied = 0;
    for (rel, source) in [
        ("adm/mesh", stage_dir.join("adm/mesh")),
        ("usr", stage_dir.join("usr")),
    ] {
        if source.exists() {
            copied += copy_staged_tree(storage, root, &source, rel)?;
        }
    }
    Ok(copied)
}

/// Runs a complete factory reset against an injected storage backend.
pub fn run_factory_reset_with(
    storage: &mut dyn FactoryStorage,
    request: &FactoryResetRequest,
) -> Result<FactoryResetReport, String> {
    if !request.yes {
        return Err(
            "factory-reset requires --yes (it erases the existing node; use install/switch for \
             non-destructive changes)"
                .to_owned(),
        );
    }
    let stage_rel = stage_relative_to_root(&request.stage_dir, &request.root)?;
    let config_path = request
        .config
        .clone()
        .unwrap_or_else(|| request.stage_dir.join("configuration.nix"));
    let verified = verify_stage(
        &request.stage_dir,
        Some(&config_path),
        &request.arch,
        request.pkg_pubkey.as_deref(),
    )?;
    let nvram_device = if let Some(device) = &request.nvram {
        Some(device.clone())
    } else if verified.spec.nvram_partition != "ram-ephemeral" {
        Some(verified.spec.nvram_partition.clone())
    } else {
        None
    };
    if let Some(device) = &nvram_device {
        let len = storage.device_len(device)?;
        if len < NVRAM_REGION_LEN {
            return Err(format!(
                "nvram device {device} is {len} bytes; expected at least {NVRAM_REGION_LEN}"
            ));
        }
    }
    let extents = if verified.spec.arch == r9_nixcfg::schema::Arch::Riscv64 {
        Some(BoardExtents::orangepi_rv2()?)
    } else {
        None
    };
    let layout = match &request.disk {
        Some(disk) => Some(validate_disk_layout_for_stage(
            storage,
            disk,
            &verified,
            extents.as_ref(),
        )?),
        None => None,
    };

    // Everything above is read-only.  The first mutation marks the pending
    // reset and removes the valid install-complete marker, forcing gen-0000
    // recovery if power is lost from here on.
    storage.checkpoint(ResetStage::Validated)?;
    let reset_state = ResetState::new(ResetPhase::Erasing);
    storage.write_root_file(
        &request.root,
        RESET_STATE_REL,
        reset_state.encode().as_bytes(),
        0o600,
    )?;
    storage.remove_root_path(&request.root, INSTALL_COMPLETE_REL)?;
    storage.checkpoint(ResetStage::PendingMarked)?;

    if let Some(device) = &nvram_device {
        let mut store = DeviceBlockStore { storage, device: device.clone() };
        erase_nvram(&mut store).map_err(|e| format!("erase nvram {device}: {e}"))?;
    }
    storage.checkpoint(ResetStage::NvramErased)?;

    if let (Some(disk), Some(layout)) = (&request.disk, &layout) {
        match &extents {
            Some(extents) => {
                wipe_disk_preserving(storage, disk, layout, extents)?;
                storage.checkpoint(ResetStage::DiskWiped)?;
                write_gpt_preserving(storage, disk, layout, extents)?;
            }
            None => {
                wipe_disk_except_boot(storage, disk, layout)?;
                storage.checkpoint(ResetStage::DiskWiped)?;
                write_plan9_partition_table(storage, disk, layout)?;
            }
        }
        storage.checkpoint(ResetStage::PartitionTableWritten)?;
        format_layout(storage, disk, layout)?;
        storage.checkpoint(ResetStage::FilesystemsFormatted)?;
    }

    let mut preserve: Vec<String> = PRESERVED_ROOT_PATHS.iter().map(|s| (*s).to_owned()).collect();
    if let Some(rel) = &stage_rel {
        preserve.push(rel.clone());
    }
    storage.wipe_root(&request.root, &preserve)?;
    storage.checkpoint(ResetStage::RootWiped)?;

    for dir in SEED_ROOT_DIRS {
        storage.create_root_dir(&request.root, dir, 0o755)?;
    }
    let objdir = crate::objtype_for(verified.spec.arch);
    storage.create_root_dir(&request.root, &format!("{objdir}/bin"), 0o755)?;
    // Materialize the launch-base scripts from preserved installer assets
    // when they are present (the installer image carries them under
    // /lib/install-base/rc/bin, as r9-install-root seeds them).
    for script in ["r9-bootstrap", "termrc", "cpurc"] {
        let source = format!("lib/install-base/rc/bin/{script}");
        if storage.root_path_exists(&request.root, &source)? {
            let bytes = storage.read_root_file(&request.root, &source)?;
            storage.write_root_file(
                &request.root,
                &format!("rc/bin/{script}"),
                &bytes,
                0o755,
            )?;
        }
    }

    storage.write_root_file(
        &request.root,
        "cfg/r9/configuration.nix",
        &verified.config_bytes,
        0o644,
    )?;
    storage.write_root_file(
        &request.root,
        "cfg/r9/hardware.nix",
        &verified.hardware_bytes,
        0o644,
    )?;
    storage.write_root_file(&request.root, "cfg/r9/pkgs.idx", &verified.index_bytes, 0o644)?;
    storage.write_root_file(
        &request.root,
        "cfg/r9/pkgs.verified",
        &verified.manifest_bytes,
        0o644,
    )?;
    for score in &verified.blob_scores {
        let path = verified.blob_path(score);
        let bytes = fs::read(&path)
            .map_err(|e| format!("re-read stage blob {}: {e}", path.display()))?;
        let expected = decode_hex32(score).map_err(|e| format!("blob score {score}: {e}"))?;
        if blake3_hash(&bytes) != expected {
            return Err(format!("stage blob {} changed after validation", path.display()));
        }
        let is_source = verified
            .packages
            .iter()
            .any(|pkg| pkg.manifest.score_hex == *score && pkg.is_source);
        if is_source {
            SourceTree::parse(&bytes)
                .map_err(|e| format!("source tree {} changed after validation: {e}", path.display()))?;
        }
        storage.write_root_file(
            &request.root,
            &format!("cfg/r9/pkgs-store/{score}"),
            &bytes,
            0o644,
        )?;
    }
    seed_staged_mesh_state(storage, &request.root, &request.stage_dir)?;
    storage.remove_root_path(&request.root, "cfg/r9/current")?;
    storage.remove_root_path(&request.root, INSTALL_COMPLETE_REL)?;
    let seeded_state = ResetState::new(ResetPhase::Seeded);
    storage.write_root_file(
        &request.root,
        RESET_STATE_REL,
        seeded_state.encode().as_bytes(),
        0o600,
    )?;
    if let Some(rel) = &stage_rel {
        storage.remove_root_path(&request.root, rel)?;
    }
    storage.checkpoint(ResetStage::RootSeeded)?;

    if request.reboot {
        storage.reboot()?;
        storage.checkpoint(ResetStage::RebootRequested)?;
    }

    Ok(FactoryResetReport {
        sysname: verified.spec.sysname.clone(),
        domain: verified.spec.domain.clone(),
        digest: verified.evaluated_digest.clone(),
        package_count: verified.packages.len(),
        stage_dir: verified.stage_dir.clone(),
        root: request.root.clone(),
        disk: request.disk.clone(),
        partitions: layout
            .as_ref()
            .map(|layout| layout.partitions.iter().map(|part| part.name.clone()).collect())
            .unwrap_or_default(),
        nvram_erased: nvram_device.is_some(),
        seeded: true,
        reboot_requested: request.reboot,
    })
}

/// Default CLI entry point over [`HostStorage`].
pub fn run_factory_reset(request: &FactoryResetRequest) -> Result<FactoryResetReport, String> {
    let mut storage = HostStorage::new();
    run_factory_reset_with(&mut storage, request)
}

// ---- reset state and install-complete markers ----

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ResetPhase {
    Erasing,
    Seeded,
    Activated,
}

impl ResetPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Erasing => "erasing",
            Self::Seeded => "seeded",
            Self::Activated => "activated",
        }
    }

}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResetState {
    pub phase: ResetPhase,
    pub generation: Option<String>,
    pub digest: Option<String>,
    pub last_error: Option<String>,
}

impl ResetState {
    pub fn new(phase: ResetPhase) -> Self {
        Self { phase, generation: None, digest: None, last_error: None }
    }

    pub fn encode(&self) -> String {
        let complete = if self.phase == ResetPhase::Activated { "yes" } else { "no" };
        let mut out = format!("phase={}\ninstall_complete={complete}\n", self.phase.as_str());
        if let Some(generation) = &self.generation {
            out.push_str(&format!("generation={generation}\n"));
        }
        if let Some(digest) = &self.digest {
            out.push_str(&format!("digest={digest}\n"));
        }
        if let Some(error) = &self.last_error {
            out.push_str(&format!("last_error={}\n", error.replace('\n', " ")));
        }
        out
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut phase = None;
        let mut generation = None;
        let mut digest = None;
        let mut last_error = None;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match key {
                "phase" => {
                    phase = match value {
                        "erasing" => Some(ResetPhase::Erasing),
                        "seeded" => Some(ResetPhase::Seeded),
                        "activated" => Some(ResetPhase::Activated),
                        _ => None,
                    };
                }
                "generation" => generation = Some(value.to_owned()),
                "digest" => digest = Some(value.to_owned()),
                "last_error" => last_error = Some(value.to_owned()),
                _ => {}
            }
        }
        Some(Self { phase: phase?, generation, digest, last_error })
    }
}

fn write_state_file(root: &Path, state: &ResetState) -> Result<(), String> {
    let path = root.join(RESET_STATE_REL);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let bytes = state.encode();
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    if file.metadata().map_err(|e| format!("stat {}: {e}", path.display()))?.len()
        > bytes.len() as u64
    {
        file = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
    }
    file.seek(SeekFrom::Start(0)).map_err(|e| format!("seek {}: {e}", path.display()))?;
    file.write_all(bytes.as_bytes()).map_err(|e| format!("write {}: {e}", path.display()))?;
    file.sync_all().map_err(|e| format!("sync {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn read_reset_state(root: &Path) -> Option<ResetState> {
    let text = fs::read_to_string(root.join(RESET_STATE_REL)).ok()?;
    ResetState::parse(&text)
}

pub fn factory_reset_pending(root: &GenerationRoot) -> bool {
    read_reset_state(root.root())
        .is_some_and(|state| state.phase != ResetPhase::Activated)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallComplete {
    pub gen_id: String,
    pub digest: String,
}

pub fn write_install_complete(
    root: &Path,
    gen_id: &str,
    digest: &str,
) -> Result<(), String> {
    let number = generation_number(gen_id)
        .filter(|number| *number >= 1)
        .ok_or_else(|| format!("install-complete requires a configured generation, got '{gen_id}'"))?;
    let gen_id = format!("gen-{number:04}");
    let digest = canonical_hex32(digest, "install-complete digest")?;
    let path = root.join(INSTALL_COMPLETE_REL);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let text = format!("{INSTALL_COMPLETE_HEADER}\n{gen_id}\n{digest}\n");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    if file.metadata().map_err(|e| format!("stat {}: {e}", path.display()))?.len()
        > text.len() as u64
    {
        file = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
    }
    file.seek(SeekFrom::Start(0)).map_err(|e| format!("seek {}: {e}", path.display()))?;
    file.write_all(text.as_bytes()).map_err(|e| format!("write {}: {e}", path.display()))?;
    file.sync_all().map_err(|e| format!("sync {}: {e}", path.display()))
}

pub fn read_install_complete(root: &Path) -> Option<InstallComplete> {
    let text = fs::read_to_string(root.join(INSTALL_COMPLETE_REL)).ok()?;
    let mut lines = text.lines();
    if lines.next() != Some(INSTALL_COMPLETE_HEADER) {
        return None;
    }
    let gen_id = lines.next()?.to_owned();
    let number = generation_number(&gen_id).filter(|number| *number >= 1)?;
    let gen_id = format!("gen-{number:04}");
    let digest = lines.next()?.to_owned();
    if lines.next().is_some() || canonical_hex32(&digest, "install-complete digest").is_err() {
        return None;
    }
    Some(InstallComplete { gen_id, digest })
}

fn generation_digest_matches(root: &GenerationRoot, number: u32, digest: &str) -> bool {
    if let Ok(text) = fs::read_to_string(root.gen_path(number).join("digest.blake3")) {
        let on_disk = text.trim();
        if canonical_hex32(on_disk, "digest.blake3").is_ok() {
            return on_disk == digest;
        }
    }
    root.read_manifest(number)
        .map(|manifest| manifest.digest == digest)
        .unwrap_or(false)
}

/// A valid install-complete marker names an existing generation whose
/// manifest digest matches.
pub fn install_complete_valid(root: &GenerationRoot) -> bool {
    let Some(marker) = read_install_complete(root.root()) else {
        return false;
    };
    let Some(number) = generation_number(&marker.gen_id) else {
        return false;
    };
    if !root.gen_path(number).is_dir() {
        return false;
    }
    root.read_manifest(number)
        .map(|manifest| manifest.gen_num == number)
        .unwrap_or(false)
        && generation_digest_matches(root, number, &marker.digest)
}

/// True whenever the pending reset state or missing/invalid install-complete
/// marker means only `gen-0000` recovery is supported (never the old node).
pub fn factory_recovery_required(root: &Path) -> bool {
    let gen_root = GenerationRoot::new(root);
    match read_reset_state(root) {
        Some(state) if state.phase == ResetPhase::Activated => !install_complete_valid(&gen_root),
        Some(_) => true,
        None => !install_complete_valid(&gen_root),
    }
}

// ---- stage C: activation health check and promotion ----

fn activation_health_check(
    root: &GenerationRoot,
    gen_id: &str,
    status: &StatusReport,
) -> Result<(u32, Manifest), String> {
    let number = generation_number(gen_id)
        .ok_or_else(|| format!("'{gen_id}' is not a generation (gen-NNNN)"))?;
    let manifest = root
        .read_manifest(number)
        .map_err(|e| format!("{gen_id}: {e}"))?;
    if manifest.gen_num != number {
        return Err(format!("{gen_id}: manifest names gen-{:04}", manifest.gen_num));
    }
    if manifest.digest.len() != 64 {
        return Err(format!("{gen_id}: manifest has no valid digest"));
    }
    if status.current.as_deref() != Some(gen_id) {
        return Err(format!(
            "{gen_id}: supervisor current is {}",
            status.current.as_deref().unwrap_or("-")
        ));
    }
    if status.desired.as_deref() != Some(gen_id) {
        return Err(format!(
            "{gen_id}: supervisor desired is {}",
            status.desired.as_deref().unwrap_or("-")
        ));
    }
    if status.pending.is_some() {
        return Err(format!("{gen_id}: a test rollback is still pending"));
    }
    let expected: BTreeSet<&str> =
        manifest.units.iter().map(|unit| unit.id.as_str()).collect();
    let active: BTreeSet<&str> =
        status.active_units.iter().map(String::as_str).collect();
    if expected != active {
        let missing: Vec<&str> = expected.difference(&active).copied().collect();
        let extra: Vec<&str> = active.difference(&expected).copied().collect();
        return Err(format!(
            "{gen_id}: active units do not match manifest (missing: {:?}, extra: {:?})",
            missing, extra
        ));
    }
    Ok((number, manifest))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromotionReport {
    pub promoted: bool,
    pub gen_id: String,
    pub digest: String,
}

/// Promotes a freshly activated factory-reset generation: health check,
/// boot-menu default, then the validated `install-complete` marker last.
/// Normal (non-factory-reset) boots return `promoted: false` untouched.
pub fn promote_factory_reset_after_activation(
    root: &GenerationRoot,
    gen_id: &str,
    status: &StatusReport,
) -> Result<PromotionReport, String> {
    if !factory_reset_pending(root) {
        return Ok(PromotionReport { promoted: false, gen_id: gen_id.to_owned(), digest: String::new() });
    }
    let (number, manifest) = activation_health_check(root, gen_id, status)?;
    let max_generations = effective_generation_spec(root, number, &manifest)
        .map(|spec| spec.boot_loader.max_generations as usize)
        .unwrap_or(10)
        .max(1);
    // 1. install-complete is the validated promotion marker; gen-0000
    //    stays the default until this marker exists.
    write_install_complete(root.root(), gen_id, &manifest.digest)?;
    // 2. Rewrite the rollback menu now that the marker names the new default
    //    (generation.rs keeps gen-0000 and emits underscore boot keys).
    root.write_boot_menu(number, max_generations)
        .map_err(|e| format!("{gen_id}: boot menu: {e}"))?;
    // 3. Mark the reset state activated.
    let mut state = ResetState::new(ResetPhase::Activated);
    state.generation = Some(gen_id.to_owned());
    state.digest = Some(manifest.digest.clone());
    write_state_file(root.root(), &state)?;
    Ok(PromotionReport {
        promoted: true,
        gen_id: gen_id.to_owned(),
        digest: manifest.digest,
    })
}

/// On activation failure after the erase, keep gen-0000 as the only recovery
/// path: do not promote, clear the half-written current pointer and
/// install-complete marker, and leave a pending state marker.
pub fn record_factory_reset_activation_failure(
    root: &GenerationRoot,
    gen_id: &str,
    reason: &str,
) -> Result<(), String> {
    if !factory_reset_pending(root) {
        return Ok(());
    }
    let current = root.current_path();
    match fs::remove_file(&current) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("remove {}: {error}", current.display())),
    }
    let complete = root.root().join(INSTALL_COMPLETE_REL);
    match fs::remove_file(&complete) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("remove {}: {error}", complete.display())),
    }
    let mut state = ResetState::new(ResetPhase::Seeded);
    state.generation = Some(gen_id.to_owned());
    state.last_error = Some(reason.to_owned());
    write_state_file(root.root(), &state)
}

/// Selected-generation boot settings for `boot-activate`: generation from
/// `--gen`/boot env or `/cfg/r9/current`, NVRAM partition from explicit
/// `--nvram`/boot env then the selected generation's manifest/config, and
/// unlock policy from the selected generation's frozen evaluated config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootActivationPlan {
    pub generation: u32,
    pub gen_id: String,
    pub nvram: Option<String>,
    pub unlock_policy: UnlockPolicy,
}

pub fn parse_unlock_policy_name(value: &str) -> Option<UnlockPolicy> {
    match value.trim() {
        "passphrase" => Some(UnlockPolicy::Passphrase),
        "platform-seed" => Some(UnlockPolicy::PlatformSeed),
        "ephemeral" => Some(UnlockPolicy::Ephemeral),
        "dual-operator" => Some(UnlockPolicy::DualOperator),
        _ => None,
    }
}

fn manifest_unlock_policy(root: &GenerationRoot, number: u32) -> Option<UnlockPolicy> {
    let text = fs::read_to_string(root.gen_path(number).join("service.manifest")).ok()?;
    let header = text.lines().next()?;
    header
        .split_whitespace()
        .find_map(|field| field.strip_prefix("unlock="))
        .and_then(parse_unlock_policy_name)
}

fn generation_evaluated_spec(
    root: &GenerationRoot,
    number: u32,
    arch: &str,
) -> Option<NodeSpec> {
    let gen_id = format!("gen-{number:04}");
    let path = root.gen_path(number).join("evaluated.nix");
    let text = fs::read_to_string(path).ok()?;
    let key = format!("/cfg/r9/generations/{gen_id}/evaluated.nix");
    let mut loader = MemoryLoader::new();
    loader.insert(&key, &text);
    evaluate_node_config(&loader, &key, arch).ok().map(|evaluated| evaluated.spec)
}

fn effective_generation_spec(
    root: &GenerationRoot,
    number: u32,
    manifest: &Manifest,
) -> Option<NodeSpec> {
    if let Some(spec) = generation_evaluated_spec(root, number, manifest.arch.as_str()) {
        return Some(spec);
    }
    let config_path = root.root().join("cfg/r9/configuration.nix");
    evaluate_node_config(
        &StdFsLoader,
        config_path.to_str()?,
        manifest.arch.as_str(),
    )
    .ok()
    .map(|evaluated| evaluated.spec)
}

pub fn boot_activation_plan(
    root: &GenerationRoot,
    generation: Option<&str>,
    nvram_flag: Option<&str>,
) -> Result<BootActivationPlan, String> {
    boot_activation_plan_with(root, generation, nvram_flag, None)
}

pub fn boot_activation_plan_with(
    root: &GenerationRoot,
    generation: Option<&str>,
    nvram_flag: Option<&str>,
    unlock_override: Option<UnlockPolicy>,
) -> Result<BootActivationPlan, String> {
    let number = match generation {
        Some(id) => generation_number(id)
            .ok_or_else(|| format!("--gen '{id}' is not a generation (gen-NNNN)"))?,
        None => root
            .read_current()
            .ok_or_else(|| "no active generation found in /cfg/r9/current".to_owned())?,
    };
    let gen_id = format!("gen-{number:04}");
    let manifest = root.read_manifest(number).map_err(|e| format!("{gen_id}: {e}"))?;
    let evaluated_spec =
        generation_evaluated_spec(root, number, manifest.arch.as_str());
    let fallback_spec = if evaluated_spec.is_none() {
        let config_path = root.root().join("cfg/r9/configuration.nix");
        config_path.to_str().and_then(|path| {
            evaluate_node_config(&StdFsLoader, path, manifest.arch.as_str())
                .ok()
                .map(|evaluated| evaluated.spec)
        })
    } else {
        None
    };
    let unlock_policy = unlock_override
        .or_else(|| evaluated_spec.as_ref().map(|spec| spec.unlock_policy))
        .or_else(|| manifest_unlock_policy(root, number))
        .or_else(|| fallback_spec.as_ref().map(|spec| spec.unlock_policy))
        .unwrap_or(UnlockPolicy::PlatformSeed);
    let nvram = nvram_flag
        .map(str::to_owned)
        .or_else(|| {
            if manifest.nvram.is_empty() {
                evaluated_spec
                    .as_ref()
                    .or(fallback_spec.as_ref())
                    .map(|spec| spec.nvram_partition.clone())
            } else {
                Some(manifest.nvram.clone())
            }
        });
    Ok(BootActivationPlan { generation: number, gen_id, nvram, unlock_policy })
}

/// Requests a system reboot on live r9 after factory-reset promotion.
pub fn request_system_reboot() -> Result<(), String> {
    #[cfg(target_os = "r9")]
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open("#c/reboot")
            .map_err(|e| format!("open #c/reboot: {e}"))?;
        file.write_all(b"reboot").map_err(|e| format!("write #c/reboot: {e}"))?;
        file.flush().map_err(|e| format!("flush #c/reboot: {e}"))
    }
    #[cfg(not(target_os = "r9"))]
    {
        Ok(())
    }
}

// Checks whether an old unlock secret is refused by the current vault.
pub fn old_passphrase_rejected(device: &str, old_secret: &[u8]) -> bool {
    let Ok(mut store) = crate::nvram::FileBlockStore::open(device) else {
        return true;
    };
    read_latest_vault_record(&mut store, crate::nvram::VaultKind::PrimaryNodeKeys, old_secret)
        .is_err()
}

// A small helper so tests and orchestration can construct a package key the
// same way package publishing does.
pub fn test_pkg_pubkey(seed: &[u8; 32]) -> String {
    encode_hex(&public_key_from_seed(seed))
}
