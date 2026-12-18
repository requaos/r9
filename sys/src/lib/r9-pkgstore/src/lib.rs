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
}

impl PkgArch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Amd64 => "amd64",
            Self::Arm64 => "arm64",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "amd64" => Some(Self::Amd64),
            "arm64" => Some(Self::Arm64),
            _ => None,
        }
    }

    pub fn from_node_arch(arch: Arch) -> Self {
        match arch {
            Arch::X86_64 => Self::Amd64,
            Arch::Aarch64 => Self::Arm64,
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
    if !record.tree_root.is_empty() {
        parse_score(&record.tree_root)
            .map_err(|_| PkgStoreError::InvalidTreeRoot(record.tree_root.clone()))?;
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
