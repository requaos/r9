#![forbid(unsafe_code)]

//! Signed Venti `R9PKG01` package store codec and deterministic generation
//! package resolver.

use std::collections::BTreeSet;
use std::fmt;

use crypto::cert::{DalekEd25519, Ed25519Signer, Ed25519Verifier};
use crypto::mac::Blake3;
use r9_nixcfg::pkgs::PackageRecord;
use r9_nixcfg::schema::{Arch, NodeSpec};

const MAGIC: &str = "R9PKG01";
const SIGN_DOMAIN: &[u8] = b"r9pkgs R9PKG01 package index";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PkgStoreError {
    BadMagic(String),
    UnknownArch(String),
    InvalidScore(String),
    InvalidTreeRoot(String),
    InvalidTreeArchive(String),
    DuplicatePackage(String),
    InvalidEntry(String),
    InvalidFormat(String),
    InvalidSignature,
    InvalidPubkey,
    MissingPackage { layer: &'static str, name: String },
    ArchMismatch { node: String, index: String },
    Io(String),
}

impl fmt::Display for PkgStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic(found) => write!(f, "bad R9PKG01 magic '{found}'"),
            Self::UnknownArch(arch) => write!(f, "unknown package index arch '{arch}'"),
            Self::InvalidScore(score) => write!(f, "invalid 64-hex Venti score '{score}'"),
            Self::InvalidTreeRoot(root) => write!(f, "invalid 64-hex tree root '{root}'"),
            Self::InvalidTreeArchive(message) => write!(f, "invalid source tree archive: {message}"),
            Self::DuplicatePackage(name) => write!(f, "duplicate package name '{name}'"),
            Self::InvalidEntry(message) => write!(f, "invalid package entry: {message}"),
            Self::InvalidFormat(message) => write!(f, "invalid package index: {message}"),
            Self::InvalidSignature => write!(f, "invalid R9PKG01 Ed25519 signature"),
            Self::InvalidPubkey => write!(f, "invalid Ed25519 public key"),
            Self::MissingPackage { layer, name } => {
                write!(f, "package '{name}' required by {layer} is not in the index")
            }
            Self::ArchMismatch { node, index } => {
                write!(f, "package index arch '{index}' does not match node arch '{node}'")
            }
            Self::Io(message) => write!(f, "package store I/O error: {message}"),
        }
    }
}

impl std::error::Error for PkgStoreError {}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PkgArch {
    Amd64,
    Arm64,
    Riscv64,
}

impl PkgArch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Amd64 => "amd64",
            Self::Arm64 => "arm64",
            Self::Riscv64 => "riscv64",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "amd64" => Some(Self::Amd64),
            "arm64" => Some(Self::Arm64),
            "riscv64" => Some(Self::Riscv64),
            _ => None,
        }
    }

    pub fn from_node_arch(arch: Arch) -> Self {
        match arch {
            Arch::X86_64 => Self::Amd64,
            Arch::Aarch64 => Self::Arm64,
            Arch::Riscv64 => Self::Riscv64,
        }
    }
}

pub fn catalog() -> &'static [PackageRecord] {
    r9_nixcfg::pkgs::CATALOG
}

pub fn is_initrd_package(name: &str) -> bool {
    r9_nixcfg::pkgs::is_initrd_package(name)
}

pub fn is_source_package(name: &str) -> bool {
    r9_nixcfg::pkgs::is_source_package(name)
}

pub fn blake3_hash(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Blake3::new();
    hasher.update(bytes);
    hasher.finalize()
}

pub fn blake3_hex(bytes: &[u8]) -> String {
    encode_hex(&blake3_hash(bytes))
}

pub fn public_key_from_seed(seed: &[u8; 32]) -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(seed)
}

/// Guest roots for the catalog's source-layer packages.
pub const SOURCE_TREE_MOUNTS: &[(&str, &str)] = &[
    ("r9-fonts", "/lib/font"),
    ("r9-nerd-fonts", "/lib/font/ttf"),
    ("r9-wallpapers", "/lib/wallpaper"),
    ("r9-man", "/sys/man"),
    ("r9-src", "/sys/src/r9"),
    ("libstd-r9-src", "/sys/src/libstd_r9"),
];

pub fn source_tree_guest_path(name: &str) -> Option<&'static str> {
    SOURCE_TREE_MOUNTS
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, path)| *path)
}

/// Canonical archive magic for a Venti-backed source tree (`R9TREE01`).
pub const SOURCE_TREE_MAGIC: &[u8] = b"R9TREE01\n";

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TreeKind {
    Dir,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    pub path: String,
    pub kind: TreeKind,
    pub mode: u32,
    pub data: Vec<u8>,
}

impl TreeEntry {
    pub fn dir(path: impl Into<String>, mode: u32) -> Self {
        Self { path: path.into(), kind: TreeKind::Dir, mode, data: Vec::new() }
    }

    pub fn file(path: impl Into<String>, mode: u32, data: impl Into<Vec<u8>>) -> Self {
        Self { path: path.into(), kind: TreeKind::File, mode, data: data.into() }
    }
}

/// A deterministic content-addressed source tree archive. Entries are sorted
/// by path bytes; directory entries carry no data and file entries are
/// length-prefixed with exact canonical headers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceTree {
    entries: Vec<TreeEntry>,
}

impl SourceTree {
    pub fn new(mut entries: Vec<TreeEntry>) -> Result<Self, PkgStoreError> {
        entries.sort_by(|left, right| left.path.as_bytes().cmp(right.path.as_bytes()));
        validate_tree_entries(&entries)?;
        Ok(Self { entries })
    }

    pub fn empty() -> Self {
        Self { entries: Vec::new() }
    }

    pub fn entries(&self) -> &[TreeEntry] {
        &self.entries
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(SOURCE_TREE_MAGIC);
        for entry in &self.entries {
            match entry.kind {
                TreeKind::Dir => out.extend_from_slice(
                    format!("D\t{:04o}\t{}\n", entry.mode, entry.path).as_bytes(),
                ),
                TreeKind::File => {
                    out.extend_from_slice(
                        format!(
                            "F\t{:04o}\t{}\t{}\n",
                            entry.mode,
                            entry.data.len(),
                            entry.path
                        )
                        .as_bytes(),
                    );
                    out.extend_from_slice(&entry.data);
                }
            }
        }
        out
    }

    pub fn root_hex(&self) -> String {
        blake3_hex(&self.encode())
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, PkgStoreError> {
        let bad = |message: &str| PkgStoreError::InvalidTreeArchive(message.to_owned());
        if !bytes.starts_with(SOURCE_TREE_MAGIC) {
            return Err(bad("bad R9TREE01 magic"));
        }
        let mut cursor = SOURCE_TREE_MAGIC.len();
        let mut entries = Vec::new();
        while cursor < bytes.len() {
            let relative_end = bytes[cursor..]
                .iter()
                .position(|byte| *byte == b'\n')
                .ok_or_else(|| bad("unterminated entry header"))?;
            let line_end = cursor + relative_end;
            let line = std::str::from_utf8(&bytes[cursor..line_end])
                .map_err(|_| bad("entry header is not UTF-8"))?;
            let fields: Vec<&str> = line.split('\t').collect();
            let (kind, mode_text, size_text, path) = match fields.as_slice() {
                ["D", mode, path] => (TreeKind::Dir, *mode, None, *path),
                ["F", mode, size, path] => (TreeKind::File, *mode, Some(*size), *path),
                _ => return Err(bad("malformed entry header")),
            };
            if mode_text.len() != 4
                || !mode_text.bytes().all(|byte| (b'0'..=b'7').contains(&byte))
            {
                return Err(bad("entry mode is not four octal digits"));
            }
            let mode = u32::from_str_radix(mode_text, 8)
                .map_err(|_| bad("entry mode is not four octal digits"))?;
            cursor = line_end + 1;
            let data = if let Some(size_text) = size_text {
                if size_text.is_empty()
                    || !size_text.bytes().all(|byte| byte.is_ascii_digit())
                {
                    return Err(bad("entry size is not a decimal integer"));
                }
                let size: usize =
                    size_text.parse().map_err(|_| bad("entry size overflows"))?;
                if size.to_string() != size_text {
                    return Err(bad("entry size is not canonical"));
                }
                let end = cursor
                    .checked_add(size)
                    .filter(|end| *end <= bytes.len())
                    .ok_or_else(|| bad("entry data is truncated"))?;
                let data = bytes[cursor..end].to_vec();
                cursor = end;
                data
            } else {
                Vec::new()
            };
            entries.push(TreeEntry { path: path.to_owned(), kind, mode, data });
        }
        validate_tree_entries(&entries)?;
        Ok(Self { entries })
    }
}

fn validate_tree_entries(entries: &[TreeEntry]) -> Result<(), PkgStoreError> {
    let bad = |message: String| PkgStoreError::InvalidTreeArchive(message);
    let mut previous: Option<&str> = None;
    let mut files = BTreeSet::new();
    for entry in entries {
        if entry.path.is_empty()
            || entry.path.starts_with('/')
            || entry.path.ends_with('/')
            || entry.path.chars().any(char::is_control)
        {
            return Err(bad(format!("invalid tree path '{}'", entry.path)));
        }
        if entry.path.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
            return Err(bad(format!("invalid tree path '{}'", entry.path)));
        }
        if entry.mode & !0o777 != 0 {
            return Err(bad(format!("invalid mode {:o} for '{}'", entry.mode, entry.path)));
        }
        if entry.kind == TreeKind::Dir && !entry.data.is_empty() {
            return Err(bad(format!("directory '{}' carries file data", entry.path)));
        }
        if let Some(prev) = previous {
            if prev.as_bytes() >= entry.path.as_bytes() {
                return Err(bad("tree entries are not sorted canonically".to_owned()));
            }
        }
        previous = Some(&entry.path);
        if entry.kind == TreeKind::File {
            files.insert(entry.path.as_str());
        }
    }
    for entry in entries {
        for (index, _) in entry.path.match_indices('/') {
            if files.contains(&entry.path[..index]) {
                return Err(bad(format!(
                    "tree path '{}' descends from a file entry",
                    entry.path
                )));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PkgRecord {
    pub name: String,
    pub version: String,
    pub arch: PkgArch,
    pub venti_score: [u8; 32],
    pub layer: String,
    pub bins: Vec<String>,
    pub tree_root: String,
}

impl PkgRecord {
    pub fn new(
        name: impl Into<String>,
        version: impl Into<String>,
        arch: PkgArch,
        venti_score: [u8; 32],
        layer: impl Into<String>,
        bins: Vec<String>,
        tree_root: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            arch,
            venti_score,
            layer: layer.into(),
            bins,
            tree_root: tree_root.into(),
        }
    }

    pub fn score_hex(&self) -> String {
        encode_hex(&self.venti_score)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PkgIndex {
    pub arch: PkgArch,
    pub created_unix: u64,
    pub entries: Vec<PkgRecord>,
    pub signature: [u8; 64],
}

impl PkgIndex {
    pub fn new(
        arch: PkgArch,
        created_unix: u64,
        mut entries: Vec<PkgRecord>,
    ) -> Result<Self, PkgStoreError> {
        let mut seen = BTreeSet::new();
        for entry in &mut entries {
            entry.arch = arch;
            validate_record(entry)?;
            entry.bins.sort();
            entry.bins.dedup();
            if !seen.insert(entry.name.clone()) {
                return Err(PkgStoreError::DuplicatePackage(entry.name.clone()));
            }
        }
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(Self { arch, created_unix, entries, signature: [0u8; 64] })
    }

    pub fn signed(mut self, seed: &[u8; 32]) -> Result<Self, PkgStoreError> {
        self.sign(seed)?;
        Ok(self)
    }

    pub fn sign(&mut self, seed: &[u8; 32]) -> Result<(), PkgStoreError> {
        let body = self.canonical_body()?;
        let digest = blake3_hash(body.as_bytes());
        self.signature = DalekEd25519.sign(seed, SIGN_DOMAIN, &digest);
        Ok(())
    }

    pub fn canonical_body(&self) -> Result<String, PkgStoreError> {
        let mut records = self.entries.clone();
        let mut seen = BTreeSet::new();
        for record in &mut records {
            record.arch = self.arch;
            validate_record(record)?;
            record.bins.sort();
            record.bins.dedup();
            if !seen.insert(record.name.clone()) {
                return Err(PkgStoreError::DuplicatePackage(record.name.clone()));
            }
        }
        records.sort_by(|left, right| left.name.cmp(&right.name));
        let mut out = format!(
            "{MAGIC}\narch={}\ncreated_unix={}\n",
            self.arch.as_str(),
            self.created_unix
        );
        for record in records {
            out.push_str(&format!(
                "pkg\t{}\t{}\t{}\t{}\t{}\t{}\n",
                record.name,
                record.version,
                record.score_hex(),
                record.layer,
                record.bins.join(","),
                record.tree_root,
            ));
        }
        Ok(out)
    }

    pub fn encode(&self) -> Result<String, PkgStoreError> {
        let mut text = self.canonical_body()?;
        text.push_str(&format!("sig={}\n", encode_hex(&self.signature)));
        Ok(text)
    }

    pub fn parse_unverified(text: &str) -> Result<Self, PkgStoreError> {
        let lines: Vec<&str> = text.lines().collect();
        if lines.first().copied() != Some(MAGIC) {
            return Err(PkgStoreError::BadMagic(
                lines.first().copied().unwrap_or("").to_owned(),
            ));
        }
        if lines.len() < 4 {
            return Err(PkgStoreError::InvalidFormat("truncated R9PKG01 index".to_owned()));
        }
        let Some(arch_text) = lines[1].strip_prefix("arch=") else {
            return Err(PkgStoreError::InvalidFormat("missing arch header".to_owned()));
        };
        let arch = PkgArch::parse(arch_text)
            .ok_or_else(|| PkgStoreError::UnknownArch(arch_text.to_owned()))?;
        let Some(created_text) = lines[2].strip_prefix("created_unix=") else {
            return Err(PkgStoreError::InvalidFormat("missing created_unix header".to_owned()));
        };
        let created_unix = created_text
            .parse::<u64>()
            .map_err(|_| PkgStoreError::InvalidFormat("non-numeric created_unix".to_owned()))?;
        let Some(sig_text) = lines.last().and_then(|line| line.strip_prefix("sig=")) else {
            return Err(PkgStoreError::InvalidSignature);
        };
        let signature = decode_hex64(sig_text).ok_or(PkgStoreError::InvalidSignature)?;

        let mut entries = Vec::new();
        let mut seen = BTreeSet::new();
        let mut previous: Option<String> = None;
        for line in &lines[3..lines.len() - 1] {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() != 7 || fields[0] != "pkg" {
                return Err(PkgStoreError::InvalidEntry(format!("malformed line '{line}'")));
            }
            let name = fields[1].to_owned();
            let version = fields[2].to_owned();
            let score = parse_score(fields[3])?;
            let layer = fields[4].to_owned();
            let bins = if fields[5].is_empty() {
                Vec::new()
            } else {
                fields[5].split(',').map(str::to_owned).collect()
            };
            let tree_root = fields[6].to_owned();
            let record = PkgRecord::new(name, version, arch, score, layer, bins, tree_root);
            validate_record(&record)?;
            if !seen.insert(record.name.clone()) {
                return Err(PkgStoreError::DuplicatePackage(record.name.clone()));
            }
            if let Some(prev) = &previous
                && prev.as_str() >= record.name.as_str()
            {
                return Err(PkgStoreError::InvalidFormat(
                    "package entries are not sorted canonically".to_owned(),
                ));
            }
            previous = Some(record.name.clone());
            entries.push(record);
        }
        Ok(Self { arch, created_unix, entries, signature })
    }

    pub fn verify(&self, pubkey: &[u8; 32]) -> Result<(), PkgStoreError> {
        let body = self.canonical_body()?;
        let digest = blake3_hash(body.as_bytes());
        if DalekEd25519.verify_strict(pubkey, SIGN_DOMAIN, &digest, &self.signature) {
            Ok(())
        } else {
            Err(PkgStoreError::InvalidSignature)
        }
    }

    pub fn parse_and_verify(text: &str, pubkey: &[u8; 32]) -> Result<Self, PkgStoreError> {
        let index = Self::parse_unverified(text)?;
        index.verify(pubkey)?;
        Ok(index)
    }

    pub fn find(&self, name: &str) -> Option<&PkgRecord> {
        self.entries.iter().find(|entry| entry.name == name)
    }
}

fn validate_record(record: &PkgRecord) -> Result<(), PkgStoreError> {
    if record.name.is_empty()
        || record.name.chars().any(|c| c.is_whitespace() || c == '\t' || c == '/')
    {
        return Err(PkgStoreError::InvalidEntry(format!(
            "invalid package name '{}'",
            record.name
        )));
    }
    if record.version.is_empty() || record.version.chars().any(|c| c.is_whitespace() || c == '\t')
    {
        return Err(PkgStoreError::InvalidEntry(format!(
            "invalid version '{}' for {}",
            record.version, record.name
        )));
    }
    if !matches!(record.layer.as_str(), "initrd" | "system" | "source") {
        return Err(PkgStoreError::InvalidEntry(format!(
            "unknown layer '{}' for {}",
            record.layer, record.name
        )));
    }
    let tree_root = if record.tree_root.is_empty() {
        None
    } else {
        Some(
            parse_score(&record.tree_root)
                .map_err(|_| PkgStoreError::InvalidTreeRoot(record.tree_root.clone()))?,
        )
    };
    if record.layer == "source" {
        let Some(root) = tree_root else {
            return Err(PkgStoreError::InvalidTreeRoot(record.tree_root.clone()));
        };
        if root != record.venti_score {
            return Err(PkgStoreError::InvalidEntry(format!(
                "source package '{}' tree_root does not match its venti score",
                record.name
            )));
        }
        if !record.bins.is_empty() {
            return Err(PkgStoreError::InvalidEntry(format!(
                "source package '{}' must not declare bins",
                record.name
            )));
        }
    }
    for bin in &record.bins {
        if bin.is_empty() || bin.chars().any(|c| c == ',' || c.is_whitespace() || c == '\t') {
            return Err(PkgStoreError::InvalidEntry(format!(
                "invalid bin '{bin}' for {}",
                record.name
            )));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPackage {
    pub name: String,
    pub version: String,
    pub arch: PkgArch,
    pub venti_score: [u8; 32],
    pub layer: String,
    pub bins: Vec<String>,
    pub tree_root: String,
}

impl ResolvedPackage {
    pub fn score_hex(&self) -> String {
        encode_hex(&self.venti_score)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedGenerationPackages {
    pub arch: PkgArch,
    pub initrd: Vec<ResolvedPackage>,
    pub system: Vec<ResolvedPackage>,
    pub source: Vec<ResolvedPackage>,
    pub pkg_manifest: String,
    pub gc_roots: String,
}

impl ResolvedGenerationPackages {
    pub fn all_packages(&self) -> impl Iterator<Item = &ResolvedPackage> {
        self.initrd.iter().chain(self.system.iter()).chain(self.source.iter())
    }

    pub fn package_count(&self) -> usize {
        let mut names = BTreeSet::new();
        for pkg in self.all_packages() {
            names.insert(pkg.name.as_str());
        }
        names.len()
    }

    pub fn pkgs_lock_text(&self) -> String {
        let mut tuples: Vec<(&str, &str, String)> = self
            .all_packages()
            .map(|pkg| (pkg.name.as_str(), pkg.version.as_str(), pkg.score_hex()))
            .collect();
        tuples.sort();
        tuples.dedup();
        let mut out = String::new();
        for (name, version, score) in tuples {
            out.push_str(&format!("{name} {version} {score}\n"));
        }
        out
    }

    pub fn initrd_digest(&self) -> String {
        let mut hasher = Blake3::new();
        hasher.update(b"r9-pkgstore initrd v1\0");
        for pkg in &self.initrd {
            hasher.update(pkg.name.as_bytes());
            hasher.update(&[0]);
            hasher.update(pkg.version.as_bytes());
            hasher.update(&[0]);
            hasher.update(&pkg.venti_score);
            hasher.update(&[0]);
        }
        encode_hex(&hasher.finalize())
    }

    pub fn find_for_binary(&self, unit_id: &str, bin: &str) -> Option<&ResolvedPackage> {
        let aliases: &[&str] = match unit_id {
            "venti" => &["ventisrv"],
            "fossil" => &["fossilsrv"],
            _ => &[],
        };
        let bin_norm = normalize_bin(bin, self.arch);
        let bin_base = bin.rsplit('/').next().unwrap_or(bin);
        for pkg in self.all_packages() {
            if pkg.name == unit_id
                || aliases.contains(&pkg.name.as_str())
                || pkg.name == bin_base
            {
                return Some(pkg);
            }
            if pkg
                .bins
                .iter()
                .any(|candidate| normalize_bin(candidate, self.arch) == bin_norm)
            {
                return Some(pkg);
            }
        }
        None
    }
}

pub fn resolve_generation_packages(
    spec: &NodeSpec,
    index: &PkgIndex,
) -> Result<ResolvedGenerationPackages, PkgStoreError> {
    let node_arch = PkgArch::from_node_arch(spec.arch);
    if node_arch != index.arch {
        return Err(PkgStoreError::ArchMismatch {
            node: node_arch.as_str().to_owned(),
            index: index.arch.as_str().to_owned(),
        });
    }
    let initrd = resolve_list(&spec.initrd.packages, "initrd", index)?;
    let system = resolve_list(&spec.environment.system_packages, "system", index)?;
    let source = resolve_list(&spec.environment.source_trees, "source", index)?;

    let mut manifest =
        format!("# r9-pkgstore pkg-manifest v1 arch={}\n", index.arch.as_str());
    for (layer, list) in [("initrd", &initrd), ("system", &system), ("source", &source)] {
        for pkg in list {
            manifest.push_str(&format!(
                "{layer}\t{}\t{}\t{}\t{}\t{}\n",
                pkg.name,
                pkg.version,
                pkg.score_hex(),
                pkg.bins.join(","),
                pkg.tree_root
            ));
        }
    }
    let mut scores = BTreeSet::new();
    for pkg in initrd.iter().chain(system.iter()).chain(source.iter()) {
        scores.insert(pkg.score_hex());
    }
    let gc_roots = scores.into_iter().map(|score| format!("{score}\n")).collect::<String>();

    Ok(ResolvedGenerationPackages {
        arch: index.arch,
        initrd,
        system,
        source,
        pkg_manifest: manifest,
        gc_roots,
    })
}

fn resolve_list(
    names: &[String],
    layer: &'static str,
    index: &PkgIndex,
) -> Result<Vec<ResolvedPackage>, PkgStoreError> {
    let mut sorted = names.to_vec();
    sorted.sort();
    sorted.dedup();
    let mut out = Vec::with_capacity(sorted.len());
    for name in sorted {
        let record = index.find(&name).ok_or_else(|| PkgStoreError::MissingPackage {
            layer,
            name: name.clone(),
        })?;
        if record.arch != index.arch {
            return Err(PkgStoreError::ArchMismatch {
                node: index.arch.as_str().to_owned(),
                index: record.arch.as_str().to_owned(),
            });
        }
        out.push(ResolvedPackage {
            name: record.name.clone(),
            version: record.version.clone(),
            arch: record.arch,
            venti_score: record.venti_score,
            layer: record.layer.clone(),
            bins: record.bins.clone(),
            tree_root: record.tree_root.clone(),
        });
    }
    Ok(out)
}

fn normalize_bin(bin: &str, arch: PkgArch) -> String {
    let mut value = bin.to_owned();
    for token in ["/<objtype>", "<objtype>"] {
        value = value.replace(token, "");
    }
    for prefix in ["/amd64", "/arm64"] {
        if let Some(rest) = value.strip_prefix(prefix)
            && rest.starts_with('/')
        {
            value = rest.to_owned();
        }
    }
    if !value.starts_with('/') {
        value.insert(0, '/');
    }
    let _ = arch;
    value
}

pub fn decode_hex32(text: &str) -> Result<[u8; 32], PkgStoreError> {
    decode_hex_fixed(text).ok_or_else(|| PkgStoreError::InvalidScore(text.to_owned()))
}

fn parse_score(text: &str) -> Result<[u8; 32], PkgStoreError> {
    decode_hex_fixed(text).ok_or_else(|| PkgStoreError::InvalidScore(text.to_owned()))
}

fn decode_hex_fixed(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = [0u8; 32];
    for (index, pair) in bytes.chunks_exact(2).enumerate() {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out[index] = (hi << 4) | lo;
    }
    Some(out)
}

fn decode_hex64(text: &str) -> Option<[u8; 64]> {
    if text.len() != 128 {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = [0u8; 64];
    for (index, pair) in bytes.chunks_exact(2).enumerate() {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out[index] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

pub fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}
