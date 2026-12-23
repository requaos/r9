#![forbid(unsafe_code)]

//! `R9PKG01` package publishing and the initrd manifest allowlist gate.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub use r9_pkgstore::{PkgArch, encode_hex};
use r9_pkgstore::{
    PkgIndex, PkgRecord, SourceTree, TreeEntry, blake3_hash, catalog, is_initrd_package,
    is_source_package,
};

use crate::{Arch, Result, std_build};

/// Early-boot-only package allowlist (locked contract, docs/r9pkgs/README.md).
pub const INITRD_ALLOWLIST: &[&str] = &[
    "boot",
    "fossilsrv",
    "ventisrv",
    "paqfs",
    "factotum",
    "ipconfig",
    "mount",
    "bind",
    "rc",
    "cat",
    "ramfs",
    "inst",
];

/// Verify every `initrd-*.toml` / `boot-fossil.toml` manifest stages only
/// early-boot allowlisted packages and no `/sys/src` source bloat.
pub fn check_initrd_allowlists(workspace: &Path) -> Result<()> {
    let root = workspace.join("xtask/manifests");
    let mut paths = Vec::new();
    collect_toml(&root, &mut paths);
    paths.sort();
    let mut problems = Vec::new();
    for path in paths {
        let rel = path
            .strip_prefix(workspace)
            .unwrap_or(&path)
            .display()
            .to_string();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) => {
                problems.push(format!("{rel}: {e}"));
                continue;
            }
        };
        let manifest = match crate::image::parse_manifest(&text) {
            Ok(manifest) => manifest,
            Err(e) => {
                problems.push(format!("{rel}: {e}"));
                continue;
            }
        };
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let is_initrd = (file_name.starts_with("initrd-") && file_name.ends_with(".toml"))
            || file_name == "boot-fossil.toml"
            || manifest.image.starts_with("initrd-")
            || manifest.image == "boot-fossil";
        if !is_initrd {
            continue;
        }
        for file in &manifest.file {
            if file.path == "/sys/src" || file.path.starts_with("/sys/src/") {
                problems.push(format!(
                    "initrd allowlist: {rel}: {} is source bloat in an initrd image",
                    file.path
                ));
            }
            if matches!(file.source, crate::image::Source::Rust) {
                let staged = file.path.rsplit('/').next().unwrap_or(&file.path);
                if !INITRD_ALLOWLIST.contains(&staged) {
                    problems.push(format!(
                        "initrd allowlist: {rel}: stages '{staged}' ({}) — not an early-boot \
                         allowlisted package",
                        file.from.as_deref().unwrap_or("unknown")
                    ));
                }
            }
        }
        for tree in &manifest.tree {
            if tree.path == "/sys/src" || tree.path.starts_with("/sys/src/") {
                problems.push(format!(
                    "initrd allowlist: {rel}: {} source tree is bloat in an initrd image",
                    tree.path
                ));
            }
        }
    }
    if problems.is_empty() {
        return Ok(());
    }
    Err(format!(
        "initrd allowlist: {} problem(s):\n{}",
        problems.len(),
        problems.join("\n")
    )
    .into())
}

pub struct PublishReport {
    pub entries: usize,
    pub pubkey: [u8; 32],
    pub out: PathBuf,
}

pub fn resolve_signing_seed(explicit: Option<&str>) -> Result<[u8; 32]> {
    if let Some(value) = explicit {
        return r9_pkgstore::decode_hex32(value.trim())
            .map_err(|e| format!("pkg-publish: --signing-seed: {e}").into());
    }
    if let Ok(value) = std::env::var("R9_PKG_SIGNING_SEED") {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return r9_pkgstore::decode_hex32(trimmed)
                .map_err(|e| format!("pkg-publish: R9_PKG_SIGNING_SEED: {e}").into());
        }
    }
    Ok(blake3_hash(b"r9pkgs local development signing seed"))
}

/// Workspace-relative source directory for each source-layer package.
/// `r9-fonts` is narrowed by `build_r9_fonts_closure` to the two desktop-base
/// `.font` faces and every subfont they name. `r9-nerd-fonts` is the real
/// Nerd Fonts the desktop carries under /lib/font/ttf (Hack Mono and DejaVu
/// Sans Mono Mono, with their notice). `r9-man` has no `sys/man` tree
/// in this repository yet, so it publishes the canonical empty archive rather
/// than a placeholder hash.
const SOURCE_TREE_SOURCES: &[(&str, Option<&str>)] = &[
    ("r9-fonts", Some("xtask/fixtures/root/lib/font")),
    ("r9-nerd-fonts", Some("xtask/fixtures/fonts/nerd")),
    ("r9-wallpapers", Some("xtask/fixtures/desktop/evidence/wall")),
    ("r9-man", None),
    ("r9-src", Some("sys/src/lib")),
    ("libstd-r9-src", Some("sys/src/libstd_r9")),
];

const R9_FONTS_SEEDS: &[&str] =
    &["bit/lucm/unicode.9.font", "bit/fixed/unicode.6x13.font"];

fn source_tree_source(name: &str) -> Result<Option<&'static str>> {
    SOURCE_TREE_SOURCES
        .iter()
        .find(|(package, _)| *package == name)
        .map(|(_, source)| *source)
        .ok_or_else(|| format!("pkg-publish: no source tree source mapped for package {name}").into())
}

fn source_tree_rel_path(rel: &Path) -> Result<String> {
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            std::path::Component::Normal(part) => {
                let part = part.to_str().ok_or_else(|| {
                    format!("pkg-publish: source tree path {} is not UTF-8", rel.display())
                })?;
                parts.push(part);
            }
            _ => {
                return Err(format!(
                    "pkg-publish: unsafe source tree path {}",
                    rel.display()
                )
                .into());
            }
        }
    }
    if parts.is_empty() {
        return Err(format!("pkg-publish: empty source tree path {}", rel.display()).into());
    }
    Ok(parts.join("/"))
}

fn source_tree_file_is_executable(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

fn collect_source_tree(root: &Path, dir: &Path, entries: &mut Vec<TreeEntry>) -> Result<()> {
    let rel = dir.strip_prefix(root).map_err(|_| {
        format!("pkg-publish: {} is outside source tree {}", dir.display(), root.display())
    })?;
    if !rel.as_os_str().is_empty() {
        entries.push(TreeEntry::dir(source_tree_rel_path(rel)?, 0o755));
    }
    let mut children = Vec::new();
    let read = fs::read_dir(dir)
        .map_err(|e| format!("pkg-publish: {}: {e}", dir.display()))?;
    for entry in read {
        let entry = entry.map_err(|e| format!("pkg-publish: {}: {e}", dir.display()))?;
        children.push(entry.path());
    }
    for child in children {
        let meta = fs::symlink_metadata(&child)
            .map_err(|e| format!("pkg-publish: {}: {e}", child.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "pkg-publish: source tree {}: symlink {} is not supported",
                root.display(),
                child.display()
            )
            .into());
        }
        if meta.is_dir() {
            if child
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| matches!(name, "target" | ".git"))
            {
                continue;
            }
            collect_source_tree(root, &child, entries)?;
        } else if meta.is_file() {
            let rel = child.strip_prefix(root).map_err(|_| {
                format!("pkg-publish: {} is outside source tree {}", child.display(), root.display())
            })?;
            let mode = if source_tree_file_is_executable(&meta) { 0o755 } else { 0o644 };
            let data = fs::read(&child)
                .map_err(|e| format!("pkg-publish: {}: {e}", child.display()))?;
            entries.push(TreeEntry::file(source_tree_rel_path(rel)?, mode, data));
        } else {
            return Err(format!(
                "pkg-publish: source tree {}: unsupported file type {}",
                root.display(),
                child.display()
            )
            .into());
        }
    }
    Ok(())
}

fn build_r9_fonts_closure(workspace: &Path) -> Result<Vec<u8>> {
    let root = workspace.join("xtask/fixtures/root/lib/font");
    if !root.is_dir() {
        return Err(format!(
            "pkg-publish: source tree for r9-fonts: {} is not a directory",
            root.display()
        )
        .into());
    }
    let canonical_root = fs::canonicalize(&root)
        .map_err(|e| format!("pkg-publish: {}: {e}", root.display()))?;
    let mut paths = std::collections::BTreeSet::new();
    for seed in R9_FONTS_SEEDS {
        let seed_path = root.join(seed);
        if !seed_path.is_file() {
            return Err(format!(
                "pkg-publish: r9-fonts seed {} is missing",
                seed_path.display()
            )
            .into());
        }
        let seed_abs = fs::canonicalize(&seed_path)
            .map_err(|e| format!("pkg-publish: {}: {e}", seed_path.display()))?;
        let seed_rel = relative_source_path(&canonical_root, &seed_abs)?;
        paths.insert(seed_rel.clone());
        let text = fs::read_to_string(&seed_abs)
            .map_err(|e| format!("pkg-publish: {}: {e}", seed_path.display()))?;
        for (index, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let tokens: Vec<&str> = trimmed.split_whitespace().collect();
            if tokens.len() == 2 && tokens.iter().all(|token| token.parse::<i32>().is_ok()) {
                continue;
            }
            let Some(token) = tokens.last() else {
                continue;
            };
            let candidate = seed_abs
                .parent()
                .unwrap_or(&canonical_root)
                .join(token);
            if !candidate.is_file() {
                return Err(format!(
                    "pkg-publish: r9-fonts {seed_rel}:{} references missing subfont {}",
                    index + 1,
                    candidate.display()
                )
                .into());
            }
            let candidate_abs = fs::canonicalize(&candidate)
                .map_err(|e| format!("pkg-publish: {}: {e}", candidate.display()))?;
            paths.insert(relative_source_path(&canonical_root, &candidate_abs)?);
        }
    }
    let mut dirs = std::collections::BTreeSet::new();
    let mut entries = Vec::new();
    for rel in paths {
        let parts: Vec<&str> = rel.split('/').collect();
        for depth in 1..parts.len() {
            dirs.insert(parts[..depth].join("/"));
        }
        let absolute = canonical_root.join(&rel);
        let meta = fs::symlink_metadata(&absolute)
            .map_err(|e| format!("pkg-publish: {}: {e}", absolute.display()))?;
        let mode = if source_tree_file_is_executable(&meta) { 0o755 } else { 0o644 };
        let data = fs::read(&absolute)
            .map_err(|e| format!("pkg-publish: {}: {e}", absolute.display()))?;
        entries.push(TreeEntry::file(rel, mode, data));
    }
    for dir in dirs {
        entries.push(TreeEntry::dir(dir, 0o755));
    }
    let tree = SourceTree::new(entries)?;
    Ok(tree.encode())
}

fn relative_source_path(root: &Path, path: &Path) -> Result<String> {
    let rel = path.strip_prefix(root).map_err(|_| {
        format!(
            "pkg-publish: {} is outside source tree {}",
            path.display(),
            root.display()
        )
    })?;
    source_tree_rel_path(rel)
}

fn build_source_tree_archive(workspace: &Path, package: &str) -> Result<Vec<u8>> {
    if package == "r9-fonts" {
        return build_r9_fonts_closure(workspace);
    }
    let Some(source) = source_tree_source(package)? else {
        return Ok(SourceTree::empty().encode());
    };
    let base = workspace.join(source);
    if !base.is_dir() {
        return Err(format!(
            "pkg-publish: source tree for {package}: {} is not a directory",
            base.display()
        )
        .into());
    }
    let mut entries = Vec::new();
    collect_source_tree(&base, &base, &mut entries)?;
    let tree = SourceTree::new(entries)?;
    Ok(tree.encode())
}

/// Build and hash every catalog binary into `venti_dir`, then write a signed
/// `R9PKG01` index to `out`.
pub fn publish_index(
    workspace: &Path,
    arch: PkgArch,
    out: &Path,
    venti_dir: &Path,
    seed: &[u8; 32],
    overrides: &[String],
    only: &[String],
    elf_dir: Option<&Path>,
    verbose: bool,
) -> Result<PublishReport> {
    let build_arch = match arch {
        PkgArch::Amd64 => Arch::X86_64,
        PkgArch::Arm64 => Arch::Aarch64,
        PkgArch::Riscv64 => Arch::Riscv64,
    };
    fs::create_dir_all(venti_dir)
        .map_err(|e| format!("pkg-publish: {}: {e}", venti_dir.display()))?;
    let mut cache: BTreeMap<String, (String, [u8; 32])> = BTreeMap::new();
    let mut entries = Vec::new();
    let selected = |name: &str| only.is_empty() || only.iter().any(|wanted| wanted == name);
    for record in catalog() {
        if !selected(record.name) {
            continue;
        }
        let layer = if is_initrd_package(record.name) {
            "initrd"
        } else if is_source_package(record.name) {
            "source"
        } else {
            "system"
        };
        let (version, score, tree_root) = match record.binary_crate {
            None if is_source_package(record.name) => {
                let bytes = build_source_tree_archive(workspace, record.name)?;
                let score = blake3_hash(&bytes);
                let score_hex = encode_hex(&score);
                let blob = venti_dir.join(&score_hex);
                if !blob.is_file() {
                    fs::write(&blob, &bytes)
                        .map_err(|e| format!("pkg-publish: {}: {e}", blob.display()))?;
                }
                ("0.0.0".to_owned(), score, score_hex)
            }
            None => (
                "0.0.0".to_owned(),
                blake3_hash(format!("source-tree:{}", record.name).as_bytes()),
                String::new(),
            ),
            Some(krate) => {
                if !cache.contains_key(krate) {
                    let example = std_build::example_dir(workspace, krate);
                    let example_ready = example.join("Cargo.toml").is_file();
                    let prebuilt = elf_dir.map(|dir| dir.join(format!("{krate}.elf")));
                    let elf = match prebuilt.filter(|path| path.is_file()) {
                        Some(path) => path,
                        None if example_ready => {
                            std_build::build(workspace, build_arch, krate, verbose)?
                        }
                        None => {
                            let hint = if krate == "r9-build" {
                                "build it with tools/r9-toolchain/crates/r9-build/scripts/cross_build.sh"
                            } else {
                                "stage-0 sysroot toolchain artifact"
                            };
                            return Err(format!(
                                "pkg-publish: package {} needs prebuilt {krate}.elf in --elf-dir \
                                 ({hint}), or --override {}",
                                record.name, record.name
                            )
                            .into());
                        }
                    };
                    let bytes = fs::read(&elf)
                        .map_err(|e| format!("pkg-publish: {}: {e}", elf.display()))?;
                    let score = blake3_hash(&bytes);
                    let score_hex = encode_hex(&score);
                    let blob = venti_dir.join(&score_hex);
                    if !blob.is_file() {
                        fs::write(&blob, &bytes)
                            .map_err(|e| format!("pkg-publish: {}: {e}", blob.display()))?;
                    }
                    let version = match source_crate_dir(workspace, krate) {
                        Some(dir) => read_cargo_version(&dir.join("Cargo.toml"))?,
                        None => toolchain_crate_version(krate)
                            .ok_or_else(|| {
                                format!(
                                    "pkg-publish: package {} has no source crate version; \
                                     pass --override",
                                    record.name
                                )
                            })?
                            .to_owned(),
                    };
                    cache.insert(krate.to_owned(), (version, score));
                }
                let (version, score) = cache[krate].clone();
                (version, score, String::new())
            }
        };
        entries.push(PkgRecord::new(
            record.name,
            version,
            arch,
            score,
            layer,
            record.bins.iter().map(|bin| (*bin).to_owned()).collect(),
            tree_root,
        ));
    }
    let created_unix = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0)
        });
    for spec in overrides {
        let (name, rest) = spec
            .split_once('=')
            .ok_or_else(|| format!("pkg-publish: --override {spec:?}: want <name>=<version>:<blob>"))?;
        let (version, blob_path) = rest
            .split_once(':')
            .ok_or_else(|| format!("pkg-publish: --override {spec:?}: want <name>=<version>:<blob>"))?;
        let bytes = fs::read(blob_path)
            .map_err(|e| format!("pkg-publish: --override {}: {e}", blob_path))?;
        let score = blake3_hash(&bytes);
        let score_hex = encode_hex(&score);
        let blob = venti_dir.join(&score_hex);
        if !blob.is_file() {
            fs::write(&blob, &bytes)
                .map_err(|e| format!("pkg-publish: {}: {e}", blob.display()))?;
        }
        let entry = entries
            .iter_mut()
            .find(|entry| entry.name == name)
            .ok_or_else(|| format!("pkg-publish: --override: no catalog entry {name:?}"))?;
        entry.version = version.to_owned();
        entry.venti_score = score;
        if entry.layer == "source" {
            entry.tree_root = score_hex;
        }
    }
    let index = PkgIndex::new(arch, created_unix, entries)?.signed(seed)?;
    let text = index.encode()?;
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("pkg-publish: {}: {e}", parent.display()))?;
    }
    fs::write(out, text).map_err(|e| format!("pkg-publish: {}: {e}", out.display()))?;
    Ok(PublishReport {
        entries: index.entries.len(),
        pubkey: r9_pkgstore::public_key_from_seed(seed),
        out: out.to_path_buf(),
    })
}

/// Source crate directory for a catalog binary crate: a libstd_r9 example, or
/// the standalone r9-build driver crate.
fn source_crate_dir(workspace: &Path, krate: &str) -> Option<PathBuf> {
    let example = std_build::example_dir(workspace, krate);
    if example.join("Cargo.toml").is_file() {
        return Some(example);
    }
    if krate == "r9-build" {
        let dir = workspace.join("tools/r9-toolchain/crates/r9-build");
        if dir.join("Cargo.toml").is_file() {
            return Some(dir);
        }
    }
    None
}

/// Pinned versions for stage-0 toolchain packages that have no example crate
/// under `sys/src/libstd_r9/examples/`.
fn toolchain_crate_version(krate: &str) -> Option<&'static str> {
    match krate {
        "rust-lld" | "clang" => Some("22.1.0"),
        "rustc" | "rustc-llvm" | "cargo" => Some("1.95.0-nightly"),
        _ => None,
    }
}

fn read_cargo_version(path: &Path) -> Result<String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("pkg-publish: {}: {e}", path.display()))?;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("version = ") {
            let version = rest.trim().trim_matches('"');
            if !version.is_empty() {
                return Ok(version.to_owned());
            }
        }
    }
    Err(format!("pkg-publish: {} has no package version", path.display()).into())
}

fn collect_toml(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_toml(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "toml") {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "r9-xtask-pkgstore-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(path.join("xtask/manifests/arm64")).unwrap();
        path
    }

    fn manifest(name: &str, files: &[(&str, &str)]) -> String {
        let mut out = format!(
            "schema = 1\narch = \"arm64\"\nimage = \"{name}\"\n"
        );
        for (path, from) in files {
            out.push_str(&format!(
                "[[file]]\npath = \"{path}\"\nsource = \"rust\"\nfrom = \"{from}\"\nmode = \"0755\"\n\n"
            ));
        }
        out
    }

    #[test]
    fn initrd_allowlist_accepts_early_boot_and_rejects_desktop_and_source_bloat() {
        let root = scratch("allow");
        let dir = root.join("xtask/manifests/arm64");
        fs::write(
            dir.join("initrd-net.toml"),
            manifest(
                "initrd-net",
                &[
                    ("/bin/boot", "target/std/aarch64/boot.elf"),
                    ("/bin/factotum", "target/std/aarch64/factotum.elf"),
                ],
            ),
        )
        .unwrap();
        check_initrd_allowlists(&root).expect("allowlisted initrd");

        fs::write(
            dir.join("initrd-bad.toml"),
            manifest(
                "initrd-bad",
                &[
                    ("/bin/boot", "target/std/aarch64/boot.elf"),
                    ("/bin/rio", "target/std/aarch64/rio.elf"),
                ],
            ),
        )
        .unwrap();
        let err = check_initrd_allowlists(&root).unwrap_err().to_string();
        assert!(err.contains("rio"), "{err}");

        fs::remove_file(dir.join("initrd-bad.toml")).unwrap();
        fs::create_dir_all(root.join("xtask/manifests")).ok();
        let mut source_bloat = manifest(
            "boot-fossil",
            &[("/bin/boot", "target/std/aarch64/boot.elf")],
        );
        source_bloat.push_str(
            "[[file]]\npath = \"/sys/src/foo.rs\"\nsource = \"workspace\"\n\
             from = \"xtask/fixtures/root/README.md\"\n",
        );
        fs::write(dir.join("boot-fossil.toml"), source_bloat).unwrap();
        let err = check_initrd_allowlists(&root).unwrap_err().to_string();
        assert!(err.contains("source bloat"), "{err}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn publish_toolchain_package_requires_prebuilt_elf_and_records_layout() {
        let root = scratch("toolchain");
        let out = root.join("pkgs.idx");
        let venti = root.join("venti");
        let seed = [0x5au8; 32];
        let only = ["rust-lld".to_owned()];

        let err = match publish_index(
            &root,
            PkgArch::Arm64,
            &out,
            &venti,
            &seed,
            &[],
            &only,
            None,
            false,
        ) {
            Ok(_) => panic!("unstaged rust-lld must fail"),
            Err(err) => err.to_string(),
        };
        assert!(err.contains("rust-lld.elf"), "{err}");
        assert!(err.contains("--elf-dir"), "{err}");
        assert!(err.contains("--override"), "{err}");

        let elfs = root.join("elfs");
        fs::create_dir_all(&elfs).unwrap();
        let bytes = b"\x7fELFrust-lld-stage0-fixture";
        fs::write(elfs.join("rust-lld.elf"), bytes).unwrap();
        let report = publish_index(
            &root,
            PkgArch::Arm64,
            &out,
            &venti,
            &seed,
            &[],
            &only,
            Some(&elfs),
            false,
        )
        .expect("prebuilt rust-lld publishes");
        assert_eq!(report.entries, 1);
        let text = fs::read_to_string(&out).unwrap();
        let index = r9_pkgstore::PkgIndex::parse_and_verify(
            &text,
            &r9_pkgstore::public_key_from_seed(&seed),
        )
        .unwrap();
        let entry = index.find("rust-lld").unwrap();
        assert_eq!(entry.version, "22.1.0");
        assert_eq!(entry.layer, "system");
        assert_eq!(entry.bins, vec!["/<objtype>/bin/rust-lld".to_owned()]);
        assert_eq!(entry.venti_score, blake3_hash(bytes));
        assert!(venti.join(encode_hex(&entry.venti_score)).is_file());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn publish_resolves_r9_starship_example_and_nerd_fonts_source_tree() {
        let root = scratch("programs");
        let example = root.join("sys/src/libstd_r9/examples/r9-starship");
        fs::create_dir_all(&example).unwrap();
        fs::write(
            example.join("Cargo.toml"),
            "[package]\nname = \"r9-starship\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let elfs = root.join("elfs");
        fs::create_dir_all(&elfs).unwrap();
        let bytes = b"\x7fELFstarship-fixture";
        fs::write(elfs.join("r9-starship.elf"), bytes).unwrap();
        let venti = root.join("venti");
        let out = root.join("starship.idx");
        let seed = [0x41u8; 32];
        let only = ["r9-starship".to_owned()];

        let report = publish_index(
            &root,
            PkgArch::Arm64,
            &out,
            &venti,
            &seed,
            &[],
            &only,
            Some(&elfs),
            false,
        )
        .expect("r9-starship example publishes");
        assert_eq!(report.entries, 1);
        let text = fs::read_to_string(&out).unwrap();
        let index = r9_pkgstore::PkgIndex::parse_and_verify(
            &text,
            &r9_pkgstore::public_key_from_seed(&seed),
        )
        .unwrap();
        let entry = index.find("r9-starship").unwrap();
        assert_eq!(entry.version, "0.1.0");
        assert_eq!(entry.layer, "system");
        assert_eq!(
            entry.bins,
            vec!["/<objtype>/bin/r9-starship".to_owned(), "/bin/starship".to_owned()]
        );
        assert_eq!(entry.venti_score, blake3_hash(bytes));

        let fixtures = root.join("xtask/fixtures/fonts/nerd");
        fs::create_dir_all(&fixtures).unwrap();
        let primary = b"\x00\x01\x00\x00tiny-primary-fixture";
        let fallback = b"\x00\x01\x00\x00tiny-fallback-fixture";
        fs::write(fixtures.join("tiny-primary.ttf"), primary).unwrap();
        fs::write(fixtures.join("tiny-fallback.ttf"), fallback).unwrap();
        let fonts_out = root.join("fonts.idx");
        let only = ["r9-nerd-fonts".to_owned()];
        let report = publish_index(
            &root,
            PkgArch::Arm64,
            &fonts_out,
            &venti,
            &seed,
            &[],
            &only,
            None,
            false,
        )
        .expect("r9-nerd-fonts source tree publishes");
        assert_eq!(report.entries, 1);
        let text = fs::read_to_string(&fonts_out).unwrap();
        let index = r9_pkgstore::PkgIndex::parse_and_verify(
            &text,
            &r9_pkgstore::public_key_from_seed(&seed),
        )
        .unwrap();
        let entry = index.find("r9-nerd-fonts").unwrap();
        assert_eq!(entry.version, "0.0.0");
        assert_eq!(entry.layer, "source");
        assert!(entry.bins.is_empty());
        assert_ne!(entry.venti_score, blake3_hash(b"source-tree:r9-nerd-fonts"));
        let score_hex = encode_hex(&entry.venti_score);
        assert_eq!(entry.tree_root, score_hex);
        let blob = fs::read(venti.join(&score_hex)).expect("published source tree blob");
        assert_eq!(blake3_hash(&blob), entry.venti_score);
        let tree = SourceTree::parse(&blob).expect("canonical R9TREE01 archive");
        assert_eq!(
            tree.entries().iter().map(|entry| entry.path.as_str()).collect::<Vec<_>>(),
            vec!["tiny-fallback.ttf", "tiny-primary.ttf"]
        );
        assert_eq!(tree.entries()[0].data, fallback);
        assert_eq!(tree.entries()[1].data, primary);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn publish_source_trees_carry_real_content_addressed_trees_for_both_archs() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let root = scratch("real-source-trees");
        let seed = [0x33u8; 32];
        let pubkey = r9_pkgstore::public_key_from_seed(&seed);
        let names = [
            "r9-fonts",
            "r9-nerd-fonts",
            "r9-wallpapers",
            "r9-man",
            "r9-src",
            "libstd-r9-src",
        ];
        let only: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        let mut tree_roots = BTreeMap::new();
        for arch in [PkgArch::Amd64, PkgArch::Arm64] {
            let venti = root.join(format!("venti-{}", arch.as_str()));
            let out = root.join(format!("source-{}.idx", arch.as_str()));
            let report = publish_index(
                workspace,
                arch,
                &out,
                &venti,
                &seed,
                &[],
                &only,
                None,
                false,
            )
            .unwrap_or_else(|err| panic!("publish source trees for {}: {err}", arch.as_str()));
            assert_eq!(report.entries, names.len());
            let text = fs::read_to_string(&out).unwrap();
            let index =
                r9_pkgstore::PkgIndex::parse_and_verify(&text, &pubkey).expect("signed index");
            for name in names {
                let entry = index.find(name).unwrap();
                assert_eq!(entry.version, "0.0.0");
                assert_eq!(entry.layer, "source");
                assert!(entry.bins.is_empty());
                assert_eq!(entry.tree_root.len(), 64);
                assert_eq!(entry.tree_root, encode_hex(&entry.venti_score));
                assert_ne!(
                    entry.venti_score,
                    blake3_hash(format!("source-tree:{name}").as_bytes()),
                    "{name} must not use the old placeholder score"
                );
                let blob = fs::read(venti.join(encode_hex(&entry.venti_score)))
                    .unwrap_or_else(|e| panic!("{name} blob: {e}"));
                assert_eq!(blake3_hash(&blob), entry.venti_score);
                let tree = SourceTree::parse(&blob).expect("canonical source tree");
                assert_eq!(tree.root_hex(), entry.tree_root);
                assert!(
                    tree.entries().iter().all(|entry| {
                        !entry.path.split('/').any(|part| matches!(part, "target" | ".git"))
                    }),
                    "{name} must exclude build and VCS directories"
                );
                match name {
                    "r9-fonts" => {
                        assert_eq!(tree.entries().len(), 155);
                        for path in [
                            "bit/lucm/unicode.9.font",
                            "bit/fixed/unicode.6x13.font",
                            "bit/lucm/latin1.9",
                            "bit/misc/cyrillic.9",
                        ] {
                            let entry = tree
                                .entries()
                                .iter()
                                .find(|entry| entry.path == path)
                                .unwrap_or_else(|| panic!("missing r9-fonts {path}"));
                            assert_eq!(
                                entry.data,
                                fs::read(
                                    workspace.join("xtask/fixtures/root/lib/font").join(path)
                                )
                                .unwrap()
                            );
                        }
                    }
                    "r9-nerd-fonts" => {
                        for file in [
                            "HackNerdFontMono-Regular.ttf",
                            "DejaVuSansMNerdFontMono-Regular.ttf",
                            "NOTICE",
                        ] {
                            let entry = tree
                                .entries()
                                .iter()
                                .find(|entry| entry.path == file)
                                .unwrap_or_else(|| panic!("missing {file}"));
                            assert_eq!(
                                entry.data,
                                fs::read(
                                    workspace.join("xtask/fixtures/fonts/nerd").join(file)
                                )
                                .unwrap()
                            );
                        }
                    }
                    "r9-wallpapers" => {
                        for file in ["test-alpha.png", "test-check.tga", "test-shore.png"] {
                            let entry = tree
                                .entries()
                                .iter()
                                .find(|entry| entry.path == file)
                                .unwrap_or_else(|| panic!("missing {file}"));
                            assert_eq!(
                                entry.data,
                                fs::read(
                                    workspace
                                        .join("xtask/fixtures/desktop/evidence/wall")
                                        .join(file)
                                )
                                .unwrap()
                            );
                        }
                    }
                    "r9-src" => {
                        let entry = tree
                            .entries()
                            .iter()
                            .find(|entry| entry.path == "r9-pkgstore/Cargo.toml")
                            .expect("r9-pkgstore source");
                        assert_eq!(
                            entry.data,
                            fs::read(workspace.join("sys/src/lib/r9-pkgstore/Cargo.toml"))
                                .unwrap()
                        );
                    }
                    "libstd-r9-src" => {
                        let entry = tree
                            .entries()
                            .iter()
                            .find(|entry| entry.path == "README.md")
                            .expect("libstd README");
                        assert_eq!(
                            entry.data,
                            fs::read(workspace.join("sys/src/libstd_r9/README.md")).unwrap()
                        );
                    }
                    "r9-man" => {
                        assert!(tree.entries().is_empty(), "no sys/man tree exists in this repo");
                    }
                    _ => unreachable!(),
                }
                if arch == PkgArch::Amd64 {
                    tree_roots.insert((*name).to_owned(), entry.tree_root.clone());
                } else {
                    assert_eq!(
                        tree_roots.get(name).map(String::as_str),
                        Some(entry.tree_root.as_str()),
                        "{name} source tree is arch-independent"
                    );
                }
            }
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn publish_r9_fonts_is_the_exact_desktop_base_two_face_closure() {
        use r9_pkgstore::TreeKind;
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let manifest_text = fs::read_to_string(workspace.join("xtask/manifests/arm64/desktop-base.toml"))
            .expect("desktop-base manifest");
        let manifest = crate::image::parse_manifest(&manifest_text).expect("manifest parses");
        let mut expected = Vec::new();
        for file in &manifest.file {
            let Some(rel) = file.path.strip_prefix("/lib/font/") else {
                continue;
            };
            expected.push((rel.to_owned(), file.from.clone().expect("workspace source")));
        }
        expected.sort();
        assert_eq!(expected.len(), 149, "desktop-base font entries");
        let expected_dir_count = manifest
            .dir
            .iter()
            .filter(|dir| dir.path.starts_with("/lib/font/"))
            .count();
        assert_eq!(expected_dir_count, 6, "desktop-base font dirs under /lib/font");

        let root = scratch("r9-fonts-closure");
        let seed = [0x46u8; 32];
        let mut first_root: Option<String> = None;
        for arch in [PkgArch::Amd64, PkgArch::Arm64] {
            let venti = root.join(format!("venti-{}", arch.as_str()));
            let out = root.join(format!("fonts-{}.idx", arch.as_str()));
            let report = publish_index(
                workspace,
                arch,
                &out,
                &venti,
                &seed,
                &[],
                &["r9-fonts".to_owned()],
                None,
                false,
            )
            .unwrap_or_else(|err| panic!("publish r9-fonts for {}: {err}", arch.as_str()));
            assert_eq!(report.entries, 1);
            let index = r9_pkgstore::PkgIndex::parse_and_verify(
                &fs::read_to_string(&out).unwrap(),
                &r9_pkgstore::public_key_from_seed(&seed),
            )
            .unwrap();
            let entry = index.find("r9-fonts").unwrap();
            let score_hex = encode_hex(&entry.venti_score);
            assert_eq!(entry.tree_root, score_hex);
            let blob = fs::read(venti.join(&score_hex)).unwrap();
            assert_eq!(blake3_hash(&blob), entry.venti_score);
            let tree = SourceTree::parse(&blob).expect("canonical R9TREE01");
            assert_eq!(tree.root_hex(), entry.tree_root);

            let dirs: Vec<&str> = tree
                .entries()
                .iter()
                .filter(|entry| entry.kind == TreeKind::Dir)
                .map(|entry| entry.path.as_str())
                .collect();
            assert_eq!(
                dirs,
                vec!["bit", "bit/fixed", "bit/jis", "bit/lucm", "bit/misc", "bit/shinonome"]
            );
            let files: Vec<_> = tree
                .entries()
                .iter()
                .filter(|entry| entry.kind == TreeKind::File)
                .collect();
            assert_eq!(files.len(), 149, "r9-fonts closure file count");
            assert_eq!(tree.entries().len(), 155, "149 files + 6 dirs");

            let actual: Vec<String> = files.iter().map(|entry| entry.path.clone()).collect();
            let expected_paths: Vec<String> = expected.iter().map(|(rel, _)| rel.clone()).collect();
            assert_eq!(actual, expected_paths, "closure matches desktop-base.toml");
            for (entry, (rel, from)) in files.iter().zip(&expected) {
                assert_eq!(
                    entry.data,
                    fs::read(workspace.join(from)).unwrap(),
                    "{rel} bytes differ from {from}"
                );
            }
            for key in [
                "bit/lucm/unicode.9.font",
                "bit/fixed/unicode.6x13.font",
                "bit/lucm/latin1.9",
                "bit/misc/cyrillic.9",
                "bit/fixed/10x20.0500",
                "bit/fixed/6x13.0000",
                "bit/jis/jis3000.16",
                "bit/shinonome/k12.3000",
            ] {
                assert!(actual.iter().any(|path| path == key), "missing key subfont {key}");
            }
            for excluded in [
                "bit/MAP",
                "bit/lucida/unicode.16.font",
                "bit/shinonome/k14.font",
                "bit/shinonome/k14.0000",
                "bit/fixed/unicode.7x13.font",
                "bit/fixed/10x20.0000",
                "bit/big5/4e00.16",
            ] {
                assert!(
                    !actual.iter().any(|path| path == excluded),
                    "unrelated font tree file {excluded} must be excluded"
                );
            }
            let mut per_dir = BTreeMap::new();
            for path in &actual {
                let dir = path.split('/').nth(1).expect("font subdir");
                *per_dir.entry(dir.to_owned()).or_insert(0usize) += 1;
            }
            assert_eq!(per_dir.get("fixed"), Some(&45));
            assert_eq!(per_dir.get("jis"), Some(&44));
            assert_eq!(per_dir.get("shinonome"), Some(&42));
            assert_eq!(per_dir.get("misc"), Some(&10));
            assert_eq!(per_dir.get("lucm"), Some(&8));
            let total_bytes: usize = files.iter().map(|entry| entry.data.len()).sum();
            assert_eq!(total_bytes, 712_113);
            if let Some(first) = &first_root {
                assert_eq!(first, &entry.tree_root, "r9-fonts score is arch-independent");
            } else {
                first_root = Some(entry.tree_root.clone());
            }
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn publish_source_tree_excludes_build_and_vcs_directories() {
        let root = scratch("source-tree-excludes");
        let wall = root.join("xtask/fixtures/desktop/evidence/wall");
        fs::create_dir_all(wall.join("target/debug")).unwrap();
        fs::create_dir_all(wall.join(".git")).unwrap();
        fs::write(wall.join("test-shore.png"), b"wallpaper-bytes").unwrap();
        fs::write(wall.join("target/debug/junk"), b"build-junk").unwrap();
        fs::write(wall.join(".git/HEAD"), b"vcs").unwrap();
        let venti = root.join("venti");
        let out = root.join("wallpapers.idx");
        let seed = [0x45u8; 32];
        let report = publish_index(
            &root,
            PkgArch::Amd64,
            &out,
            &venti,
            &seed,
            &[],
            &["r9-wallpapers".to_owned()],
            None,
            false,
        )
        .expect("wallpaper source tree publishes");
        assert_eq!(report.entries, 1);
        let index = r9_pkgstore::PkgIndex::parse_and_verify(
            &fs::read_to_string(&out).unwrap(),
            &r9_pkgstore::public_key_from_seed(&seed),
        )
        .unwrap();
        let entry = index.find("r9-wallpapers").unwrap();
        let blob = fs::read(venti.join(encode_hex(&entry.venti_score))).unwrap();
        let tree = SourceTree::parse(&blob).unwrap();
        assert_eq!(
            tree.entries().iter().map(|entry| entry.path.as_str()).collect::<Vec<_>>(),
            vec!["test-shore.png"]
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn publish_rejects_a_missing_source_tree_directory() {
        let root = scratch("missing-source-tree");
        let seed = [0x44u8; 32];
        let err = match publish_index(
            &root,
            PkgArch::Amd64,
            &root.join("fonts.idx"),
            &root.join("venti"),
            &seed,
            &[],
            &["r9-fonts".to_owned()],
            None,
            false,
        ) {
            Ok(_) => panic!("missing source tree must fail"),
            Err(err) => err.to_string(),
        };
        assert!(err.contains("r9-fonts"), "{err}");
        assert!(err.contains("xtask/fixtures/root/lib/font"), "{err}");
        assert!(err.contains("not a directory"), "{err}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn signing_seed_requires_strict_32_byte_hex() {
        let seed = resolve_signing_seed(Some(&"ab".repeat(32))).unwrap();
        assert_eq!(seed, [0xabu8; 32]);
        assert!(resolve_signing_seed(Some("not-hex")).is_err());
        assert!(resolve_signing_seed(Some("abcd")).is_err());
    }

    #[test]
    fn initrd_allowlist_is_the_locked_twelve_package_set() {
        assert_eq!(INITRD_ALLOWLIST.len(), 12);
        for name in ["boot", "fossilsrv", "ventisrv", "paqfs", "inst"] {
            assert!(INITRD_ALLOWLIST.contains(&name), "{name}");
        }
        assert!(!INITRD_ALLOWLIST.contains(&"rio"));
        assert!(!INITRD_ALLOWLIST.contains(&"r9-src"));
    }

    #[test]
    fn publish_index_handles_full_catalog_for_both_amd64_and_arm64() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let root = scratch("full-catalog");
        let elfs = root.join("elfs");
        fs::create_dir_all(&elfs).unwrap();
        let mut seen = std::collections::BTreeSet::new();
        for record in catalog() {
            if let Some(krate) = record.binary_crate
                && seen.insert(krate)
            {
                let payload = format!("\x7fELF-stub-{krate}");
                fs::write(elfs.join(format!("{krate}.elf")), payload.as_bytes()).unwrap();
            }
        }
        let seed = [0x7bu8; 32];
        let pubkey = r9_pkgstore::public_key_from_seed(&seed);
        for arch in [PkgArch::Amd64, PkgArch::Arm64] {
            let venti = root.join(format!("venti-{}", arch.as_str()));
            let out = root.join(format!("pkgs-{}.idx", arch.as_str()));
            let report = publish_index(
                workspace,
                arch,
                &out,
                &venti,
                &seed,
                &[],
                &[],
                Some(&elfs),
                false,
            )
            .unwrap_or_else(|err| panic!("publish full catalog for {}: {err}", arch.as_str()));
            assert_eq!(report.entries, catalog().len());
            let text = fs::read_to_string(&out).unwrap();
            let index = r9_pkgstore::PkgIndex::parse_and_verify(&text, &pubkey)
                .expect("verify published full catalog");
            assert_eq!(index.arch, arch);
            assert_eq!(index.entries.len(), catalog().len());
            for record in catalog() {
                assert!(
                    index.find(record.name).is_some(),
                    "missing {} in {} index",
                    record.name,
                    arch.as_str()
                );
            }
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
