#![forbid(unsafe_code)]

//! Remote package acquisition for the Plan r9 installer.
//!
//! Everything here is pre-erasure staging: a signed `R9PKG01` index is
//! verified against an explicitly supplied Ed25519 trust root, the selected
//! generation closure is resolved with `r9_pkgstore::resolve_generation_packages`,
//! and only the blobs in that closure are fetched.  Blobs are streamed into
//! `.part` files, verified by BLAKE3 (and `R9TREE01` parsing for source
//! trees), fsynced, and only then renamed into `pkgs-store/<score>`.
//! `pkgs.verified` is written last as the commit manifest.
//!
//! Interface contract (WS-G / D1 / orchestrator):
//!
//! * `stage_packages(source, trust_pubkey_hex_or_bytes, selection, stage_dir)`
//!   accepts a [`PackageSource`] (or a local path / URL via `Into`), a
//!   [`TrustPubkey`] (`&str`, `&String`, `&[u8; 32]`, `&[u8]`, ...), a
//!   [`PackageSelection`] (`&NodeSpec` or `&PackageClosure`), and a staging
//!   directory.  [`stage_packages_with_options`] adds injectable free space,
//!   HTTP timeout and retry settings.
//! * [`verify_staged_packages`] (with pinned key or
//!   [`verify_staged_packages_unpinned`]) independently re-verifies the index
//!   signature, architecture, closure resolution, manifest and every blob.
//! * Staging writes `pkgs.idx` (the exact verified source bytes),
//!   `pkgs-store/<64hex-score>` blobs and `pkgs.verified`:
//!
//!   ```text
//!   # r9-install pkgs.verified v1
//!   arch=<amd64|arm64|riscv64>
//!   index_blake3=<blake3 of exact pkgs.idx bytes>
//!   index_pubkey=<64hex>
//!   package=<layer>\t<name>\t<version>\t<scorehex>\t<tree_root_or_->
//!   ```
//!
//!   Package lines are sorted and deduplicated.
//! * `NodeSpec` supplies `arch`, `boot.initrd.packages`,
//!   `environment.systemPackages` and `environment.sourceTrees`; the trusted
//!   package-index pubkey is always passed explicitly so this module has no
//!   dependency on a future `spec.pkg_index_pubkey` field.
//! * Remote sources use HTTPS with the same pure-Rust `rustls` +
//!   `rustls-rustcrypto` provider as nettools; HTTP is accepted for local
//!   mock/test servers.  URLs with userinfo/credentials are rejected before
//!   any request and never echoed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crypto::mac::Blake3;
use r9_nixcfg::schema::NodeSpec;
use r9_nixcfg::{MemoryLoader, evaluate_node_config};
use r9_pkgstore::{
    PkgArch, PkgIndex, PkgStoreError, ResolvedGenerationPackages, SourceTree, blake3_hex,
    decode_hex32, encode_hex, resolve_generation_packages,
};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

pub const INDEX_FILE: &str = "pkgs.idx";
pub const STORE_DIR: &str = "pkgs-store";
pub const MANIFEST_FILE: &str = "pkgs.verified";
pub const MANIFEST_HEADER: &str = "# r9-install pkgs.verified v1";
pub const STAGE_LOCK_FILE: &str = ".r9-install-stage.lock";
pub const PART_SUFFIX: &str = ".part";

const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;
const IO_CHUNK: usize = 32 * 1024;

// ---------------------------------------------------------------------------
// Trusted pubkey input
// ---------------------------------------------------------------------------

/// Accept a 64-hex Ed25519 public key or its 32 raw bytes.
pub trait TrustPubkey {
    fn decode_trust_pubkey(&self) -> Result<[u8; 32], String>;
}

fn decode_pubkey_bytes(bytes: &[u8]) -> Result<[u8; 32], String> {
    match bytes.len() {
        32 => {
            let mut out = [0u8; 32];
            out.copy_from_slice(bytes);
            Ok(out)
        }
        64 => {
            let text = std::str::from_utf8(bytes)
                .map_err(|_| "trusted package index pubkey is not UTF-8".to_owned())?;
            let lower = text.trim().to_ascii_lowercase();
            if lower.len() != 64 {
                return Err("trusted package index pubkey must be 64 hex chars or 32 bytes".into());
            }
            decode_hex32(&lower).map_err(|e| format!("trusted package index pubkey: {e}"))
        }
        len => Err(format!(
            "trusted package index pubkey must be 64 hex chars or 32 raw bytes (got {len} bytes)"
        )),
    }
}

impl TrustPubkey for str {
    fn decode_trust_pubkey(&self) -> Result<[u8; 32], String> {
        decode_pubkey_bytes(self.as_bytes())
    }
}

impl TrustPubkey for String {
    fn decode_trust_pubkey(&self) -> Result<[u8; 32], String> {
        self.as_str().decode_trust_pubkey()
    }
}

impl TrustPubkey for [u8; 32] {
    fn decode_trust_pubkey(&self) -> Result<[u8; 32], String> {
        Ok(*self)
    }
}

impl TrustPubkey for [u8; 64] {
    fn decode_trust_pubkey(&self) -> Result<[u8; 32], String> {
        decode_pubkey_bytes(self)
    }
}

impl TrustPubkey for [u8] {
    fn decode_trust_pubkey(&self) -> Result<[u8; 32], String> {
        decode_pubkey_bytes(self)
    }
}

impl TrustPubkey for Vec<u8> {
    fn decode_trust_pubkey(&self) -> Result<[u8; 32], String> {
        decode_pubkey_bytes(self)
    }
}

impl TrustPubkey for &[u8] {
    fn decode_trust_pubkey(&self) -> Result<[u8; 32], String> {
        decode_pubkey_bytes(self)
    }
}

impl TrustPubkey for &str {
    fn decode_trust_pubkey(&self) -> Result<[u8; 32], String> {
        decode_pubkey_bytes(self.as_bytes())
    }
}

/// Optional trust root input for [`verify_staged_packages`]: accepts a
/// pinned key (`&str`, `&String`, `[u8; 32]`, `&[u8; 32]`, `&[u8]`, ...),
/// `Some(&key)`, or `()` for manifest-key-only consistency checking.
pub trait TrustChoice {
    fn trust_choice(&self) -> Result<Option<[u8; 32]>, String>;
}

impl<T: TrustPubkey + ?Sized> TrustChoice for &T {
    fn trust_choice(&self) -> Result<Option<[u8; 32]>, String> {
        (*self).decode_trust_pubkey().map(Some)
    }
}

impl<T: TrustPubkey + ?Sized> TrustChoice for Option<&T> {
    fn trust_choice(&self) -> Result<Option<[u8; 32]>, String> {
        match self {
            Some(key) => key.decode_trust_pubkey().map(Some),
            None => Ok(None),
        }
    }
}

impl TrustChoice for () {
    fn trust_choice(&self) -> Result<Option<[u8; 32]>, String> {
        Ok(None)
    }
}

impl TrustChoice for String {
    fn trust_choice(&self) -> Result<Option<[u8; 32]>, String> {
        self.decode_trust_pubkey().map(Some)
    }
}

impl TrustChoice for Vec<u8> {
    fn trust_choice(&self) -> Result<Option<[u8; 32]>, String> {
        self.decode_trust_pubkey().map(Some)
    }
}

impl TrustChoice for [u8; 32] {
    fn trust_choice(&self) -> Result<Option<[u8; 32]>, String> {
        self.decode_trust_pubkey().map(Some)
    }
}

// ---------------------------------------------------------------------------
// Source selection and TLS policy
// ---------------------------------------------------------------------------

/// Transport trust for an HTTPS package source.  The signed package index
/// has its own Ed25519 trust root, separate from transport TLS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TlsTrust {
    /// A PEM bundle or single DER certificate to trust as the server root.
    RootsPem(PathBuf),
    /// Try the image/host's standard CA bundle locations.
    DefaultRoots,
}

pub const DEFAULT_ROOT_PATHS: &[&str] = &[
    "/sys/lib/tls/ca.pem",
    "/etc/ssl/cert.pem",
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsOptions {
    pub trust: TlsTrust,
}

impl Default for TlsOptions {
    fn default() -> Self {
        Self { trust: TlsTrust::DefaultRoots }
    }
}

impl TlsOptions {
    pub fn roots_pem(path: impl Into<PathBuf>) -> Self {
        Self { trust: TlsTrust::RootsPem(path.into()) }
    }
}

/// Package source accepted by the installer staging API.
///
/// `Local` is a `/cfg/r9` style directory (`<root>/pkgs.idx` and blobs under
/// `pkgs-store/`, `store/` or `venti/`).  `Venti` is an explicit
/// content-addressed directory backend (index path plus store directory).
/// `Remote` is an HTTP/HTTPS index base or direct `.idx` URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageSource {
    Local { root: PathBuf },
    Venti { index_path: PathBuf, store_dir: PathBuf },
    Remote { base_url: String, tls: TlsOptions },
}

impl PackageSource {
    pub fn local(root: impl Into<PathBuf>) -> Self {
        Self::Local { root: root.into() }
    }

    pub fn venti(index_path: impl Into<PathBuf>, store_dir: impl Into<PathBuf>) -> Self {
        Self::Venti { index_path: index_path.into(), store_dir: store_dir.into() }
    }

    pub fn remote(base_url: impl Into<String>) -> Self {
        Self::Remote { base_url: base_url.into(), tls: TlsOptions::default() }
    }

    pub fn remote_with_tls(base_url: impl Into<String>, tls: TlsOptions) -> Self {
        Self::Remote { base_url: base_url.into(), tls }
    }

    /// Host part of a remote source URL, for DNS/connectivity probes.
    pub fn remote_host(&self) -> Option<String> {
        let Self::Remote { base_url, .. } = self else { return None };
        parse_http_url(base_url).ok().map(|url| url.host)
    }

    /// URL of the signed index for a remote source (never includes userinfo).
    pub fn index_url(&self) -> Result<Option<String>, String> {
        let Self::Remote { base_url, tls } = self else { return Ok(None) };
        let client = RemoteClient::new(base_url, tls, 30)?;
        Ok(Some(client.index_url.to_text()))
    }
}

impl From<&PackageSource> for PackageSource {
    fn from(value: &PackageSource) -> Self {
        value.clone()
    }
}

impl From<&str> for PackageSource {
    fn from(value: &str) -> Self {
        let trimmed = value.trim();
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            Self::remote(trimmed)
        } else if let Some(path) = trimmed.strip_prefix("file://") {
            Self::local(path)
        } else {
            Self::local(trimmed)
        }
    }
}

impl From<String> for PackageSource {
    fn from(value: String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<&String> for PackageSource {
    fn from(value: &String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<&Path> for PackageSource {
    fn from(value: &Path) -> Self {
        Self::local(value.to_path_buf())
    }
}

impl From<PathBuf> for PackageSource {
    fn from(value: PathBuf) -> Self {
        Self::local(value)
    }
}

// ---------------------------------------------------------------------------
// Selection: NodeSpec or a standalone package closure
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageClosure {
    pub arch: PkgArch,
    pub initrd: Vec<String>,
    pub system: Vec<String>,
    pub source: Vec<String>,
}

impl PackageClosure {
    pub fn new(
        arch: PkgArch,
        initrd: Vec<String>,
        system: Vec<String>,
        source: Vec<String>,
    ) -> Self {
        Self { arch, initrd, system, source }
    }

    pub fn from_spec(spec: &NodeSpec) -> Self {
        Self {
            arch: PkgArch::from_node_arch(spec.arch),
            initrd: spec.initrd.packages.clone(),
            system: spec.environment.system_packages.clone(),
            source: spec.environment.source_trees.clone(),
        }
    }
}

/// Either a full [`NodeSpec`] or a [`PackageClosure`] can be staged against
/// an index.  Both resolve through `r9_pkgstore::resolve_generation_packages`.
pub trait PackageSelection {
    fn selection_arch(&self) -> PkgArch;
    fn resolve_against(
        &self,
        index: &PkgIndex,
    ) -> Result<ResolvedGenerationPackages, PkgStoreError>;
}

impl PackageSelection for NodeSpec {
    fn selection_arch(&self) -> PkgArch {
        PkgArch::from_node_arch(self.arch)
    }

    fn resolve_against(
        &self,
        index: &PkgIndex,
    ) -> Result<ResolvedGenerationPackages, PkgStoreError> {
        resolve_generation_packages(self, index)
    }
}

impl PackageSelection for PackageClosure {
    fn selection_arch(&self) -> PkgArch {
        self.arch
    }

    fn resolve_against(
        &self,
        index: &PkgIndex,
    ) -> Result<ResolvedGenerationPackages, PkgStoreError> {
        let spec = closure_node_spec(self)?;
        resolve_generation_packages(&spec, index)
    }
}

fn closure_node_spec(closure: &PackageClosure) -> Result<NodeSpec, PkgStoreError> {
    let arch_text = match closure.arch {
        PkgArch::Amd64 => "x86_64",
        PkgArch::Arm64 => "aarch64",
        PkgArch::Riscv64 => "riscv64",
    };
    let config = r#"
        { ... }:
        {
          networking = { sysname = "stage"; domain = "stage.r9"; };
          mesh.authority = {
            enable = true;
            mode = "standalone";
            rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
          };
          boot.initrd.packages = [ "boot" "fossilsrv" ];
          environment.systemPackages = [ "migd" ];
          environment.sourceTrees = [ ];
          programs.git.enable = false;
          services.cpu.enable = false;
          services.cpu.migration.enable = false;
          services.desktop.enable = false;
          services.fossil.enable = false;
          services.venti.enable = false;
          system.stateVersion = "2026.12";
        }
    "#;
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", config);
    let evaluated = evaluate_node_config(&loader, "/cfg/r9/configuration.nix", arch_text)
        .map_err(|e| PkgStoreError::InvalidFormat(format!("closure evaluation: {e}")))?;
    let mut spec = evaluated.spec;
    spec.initrd.packages = closure.initrd.clone();
    spec.environment.system_packages = closure.system.clone();
    spec.environment.source_trees = closure.source.clone();
    Ok(spec)
}

// ---------------------------------------------------------------------------
// Reports, options and manifest types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedPackage {
    pub layer: String,
    pub name: String,
    pub version: String,
    pub score_hex: String,
    pub tree_root: Option<String>,
}

impl StagedPackage {
    pub fn manifest_line(&self) -> String {
        format!(
            "package={}\t{}\t{}\t{}\t{}",
            self.layer,
            self.name,
            self.version,
            self.score_hex,
            self.tree_root.as_deref().unwrap_or("-")
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageReport {
    pub arch: PkgArch,
    pub index_blake3: String,
    pub index_pubkey: String,
    pub packages: Vec<StagedPackage>,
    pub downloaded: Vec<String>,
    pub cached: Vec<String>,
    pub bytes_downloaded: u64,
    pub bytes_resumed: u64,
    pub stage_dir: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyReport {
    pub arch: PkgArch,
    pub index_blake3: String,
    pub index_pubkey: String,
    pub packages: Vec<StagedPackage>,
    pub blobs: usize,
    pub bytes_verified: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageOptions {
    /// Injectable free-space value for deterministic capacity tests.  When
    /// `None`, staging probes the filesystem best-effort (`df -k -P`).
    pub free_bytes_override: Option<u64>,
    pub http_timeout_secs: u64,
    /// One initial attempt plus this many restarts on completed-but-corrupt
    /// downloads.  Truncated/network errors keep `.part` for the next call.
    pub max_blob_attempts: u32,
}

impl Default for StageOptions {
    fn default() -> Self {
        Self { free_bytes_override: None, http_timeout_secs: 30, max_blob_attempts: 2 }
    }
}

impl StageOptions {
    pub fn with_free_bytes(mut self, bytes: u64) -> Self {
        self.free_bytes_override = Some(bytes);
        self
    }

    pub fn with_timeout_secs(mut self, secs: u64) -> Self {
        self.http_timeout_secs = secs;
        self
    }

    pub fn with_max_attempts(mut self, attempts: u32) -> Self {
        self.max_blob_attempts = attempts;
        self
    }
}

// ---------------------------------------------------------------------------
// Public staging and verification API
// ---------------------------------------------------------------------------

/// Stage and verify the selected package closure into `stage_dir`.
///
/// The source may be a local `/cfg/r9`-style directory, a content-addressed
/// Venti directory, or an HTTP/HTTPS base URL.  The Ed25519 trust root is
/// supplied separately.
pub fn stage_packages<S, P>(
    source: impl Into<PackageSource>,
    trust_pubkey: &P,
    selection: &S,
    stage_dir: impl AsRef<Path>,
) -> Result<StageReport, String>
where
    S: PackageSelection + ?Sized,
    P: TrustPubkey + ?Sized,
{
    stage_packages_with_options(
        source,
        trust_pubkey,
        selection,
        stage_dir,
        &StageOptions::default(),
    )
}

pub fn stage_packages_with_options<S, P>(
    source: impl Into<PackageSource>,
    trust_pubkey: &P,
    selection: &S,
    stage_dir: impl AsRef<Path>,
    options: &StageOptions,
) -> Result<StageReport, String>
where
    S: PackageSelection + ?Sized,
    P: TrustPubkey + ?Sized,
{
    let source = source.into();
    let pubkey = trust_pubkey.decode_trust_pubkey()?;
    let pubkey_hex = encode_hex(&pubkey);
    let stage_dir = stage_dir.as_ref().to_path_buf();

    fs::create_dir_all(&stage_dir)
        .map_err(|e| format!("staging directory {}: {e}", stage_dir.display()))?;
    let _lock = StageLock::acquire(&stage_dir)?;

    let manifest_path = stage_dir.join(MANIFEST_FILE);
    match fs::remove_file(&manifest_path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("remove stale {}: {e}", manifest_path.display())),
    }

    let store_dir = stage_dir.join(STORE_DIR);
    fs::create_dir_all(&store_dir)
        .map_err(|e| format!("staging store {}: {e}", store_dir.display()))?;

    let client = SourceClient::new(&source, options)?;
    let index_bytes = client.index_bytes(options)?;

    let index_text = std::str::from_utf8(&index_bytes)
        .map_err(|_| "package index is not valid UTF-8".to_owned())?;
    let index = PkgIndex::parse_and_verify(index_text, &pubkey)
        .map_err(|e| format!("package index verification failed: {e}"))?;
    let selection_arch = selection.selection_arch();
    if index.arch != selection_arch {
        return Err(format!(
            "package index arch '{}' does not match target arch '{}'",
            index.arch.as_str(),
            selection_arch.as_str()
        ));
    }
    let resolved = selection
        .resolve_against(&index)
        .map_err(|e| format!("package closure resolution failed: {e}"))?;
    let packages = staged_packages_from_resolved(&resolved);
    let index_blake3 = blake3_hex(&index_bytes);

    let mut by_score: BTreeMap<String, Vec<StagedPackage>> = BTreeMap::new();
    for package in &packages {
        by_score.entry(package.score_hex.clone()).or_default().push(package.clone());
    }

    struct PendingBlob {
        score: String,
        handle: BlobHandle,
        packages: Vec<StagedPackage>,
    }

    let mut cached = Vec::new();
    let mut pending = Vec::new();
    let mut needed_bytes: u64 = index_bytes.len() as u64;
    let mut bytes_resumed: u64 = 0;

    for (score, score_packages) in &by_score {
        let final_path = store_dir.join(score);
        if final_path.is_file() {
            match verify_existing_blob(&final_path, score, score_packages) {
                Ok(_) => {
                    cached.push(score.clone());
                    continue;
                }
                Err(_) => {
                    let _ = fs::remove_file(&final_path);
                }
            }
        }
        let handle = client.resolve_blob(score)?;
        let declared = client.declared_size(&handle, score, options)?;
        let part_path = part_path(&store_dir, score);
        let mut existing = file_len(&part_path).unwrap_or(0);
        if let Some(total) = declared
            && existing > total
        {
            let _ = fs::remove_file(&part_path);
            existing = 0;
        }
        if let Some(total) = declared {
            needed_bytes = needed_bytes.saturating_add(total.saturating_sub(existing));
        }
        bytes_resumed = bytes_resumed.saturating_add(existing);
        pending.push(PendingBlob {
            score: score.clone(),
            handle,
            packages: score_packages.clone(),
        });
    }

    let available = options.free_bytes_override.or_else(|| probe_free_space(&stage_dir));
    if let Some(available) = available
        && needed_bytes > available
    {
        return Err(format!(
            "insufficient free space in {}: need {needed_bytes} bytes, available {available} bytes",
            stage_dir.display()
        ));
    }
    let mut budget = SpaceBudget { available, charged: 0 };
    budget.charge(index_bytes.len() as u64, &stage_dir)?;

    let mut downloaded = Vec::new();
    let mut bytes_downloaded = 0u64;
    let max_attempts = options.max_blob_attempts.max(1);

    for blob in pending {
        let part = part_path(&store_dir, &blob.score);
        let mut last_error: Option<String> = None;
        let mut completed = false;
        for attempt in 0..max_attempts {
            let remaining = budget.remaining();
            let fetched =
                match client.fetch_to_part(&blob.handle, &blob.score, &part, remaining, options) {
                    Ok(fetched) => fetched,
                    Err(error) => {
                        last_error = Some(error);
                        break;
                    }
                };
            if let Err(error) = budget.charge(fetched.bytes_written, &stage_dir) {
                let _ = fs::remove_file(&part);
                return Err(error);
            }
            let hash = match hash_file(&part) {
                Ok(hash) => hash,
                Err(error) => {
                    let _ = fs::remove_file(&part);
                    last_error = Some(error);
                    continue;
                }
            };
            let expected = decode_hex32(&blob.score)
                .map_err(|e| format!("staged score {}: {e}", blob.score))?;
            if hash.0 != expected {
                let _ = fs::remove_file(&part);
                last_error = Some(format!(
                    "blob {} BLAKE3 mismatch: expected {}, got {} ({} bytes)",
                    blob.score,
                    blob.score,
                    encode_hex(&hash.0),
                    hash.1
                ));
                continue;
            }
            if let Err(error) = validate_source_trees_in(&part, &blob.packages) {
                let _ = fs::remove_file(&part);
                last_error = Some(error);
                continue;
            }
            if let Err(error) = sync_file(&part) {
                let _ = fs::remove_file(&part);
                last_error = Some(error);
                continue;
            }
            let final_path = store_dir.join(&blob.score);
            if final_path.exists() {
                let _ = fs::remove_file(&final_path);
            }
            match fs::rename(&part, &final_path) {
                Ok(()) => {
                    sync_dir(&store_dir);
                    downloaded.push(blob.score.clone());
                    bytes_downloaded = bytes_downloaded.saturating_add(fetched.bytes_written);
                    completed = true;
                    break;
                }
                Err(e) => {
                    last_error =
                        Some(format!("rename {} -> {}: {e}", part.display(), final_path.display()));
                    let _ = attempt;
                    break;
                }
            }
        }
        if !completed {
            return Err(last_error.unwrap_or_else(|| {
                format!("blob {} could not be staged after {max_attempts} attempts", blob.score)
            }));
        }
    }

    let index_path = stage_dir.join(INDEX_FILE);
    write_atomic(&index_path, &index_bytes)?;
    let manifest = format_manifest(selection_arch, &index_blake3, &pubkey_hex, &packages);
    write_atomic(&manifest_path, manifest.as_bytes())?;

    // A stage report is never returned until the independent verifier agrees.
    if let Err(error) = verify_staged_packages_with_pubkey(&stage_dir, selection, &pubkey) {
        let _ = fs::remove_file(&manifest_path);
        return Err(format!("staged package verification failed: {error}"));
    }

    Ok(StageReport {
        arch: selection_arch,
        index_blake3,
        index_pubkey: pubkey_hex,
        packages,
        downloaded,
        cached,
        bytes_downloaded,
        bytes_resumed,
        stage_dir,
    })
}

pub fn verify_staged_packages_with_pubkey<S, P>(
    stage_dir: impl AsRef<Path>,
    selection: &S,
    trust_pubkey: &P,
) -> Result<VerifyReport, String>
where
    S: PackageSelection + ?Sized,
    P: TrustPubkey + ?Sized,
{
    verify_staged_packages(stage_dir, selection, Some(trust_pubkey))
}

pub fn verify_staged_packages_unpinned<S>(
    stage_dir: impl AsRef<Path>,
    selection: &S,
) -> Result<VerifyReport, String>
where
    S: PackageSelection + ?Sized,
{
    verify_staged_packages(stage_dir, selection, ())
}

/// Independently verify a staged directory against `selection` and,
/// optionally, a pinned Ed25519 trust root.  `trust_pubkey` accepts a key
/// directly, `Some(&key)`, or `()`.  With no pinned key the index signature
/// is checked against the pubkey recorded in `pkgs.verified` (internal
/// consistency only; prefer pinning).
pub fn verify_staged_packages<S, T>(
    stage_dir: impl AsRef<Path>,
    selection: &S,
    trust_pubkey: T,
) -> Result<VerifyReport, String>
where
    S: PackageSelection + ?Sized,
    T: TrustChoice,
{
    let stage_dir = stage_dir.as_ref();
    let manifest_path = stage_dir.join(MANIFEST_FILE);
    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("staged manifest {}: {e}", manifest_path.display()))?;
    let manifest = parse_manifest(&manifest_text)?;

    let selection_arch = selection.selection_arch();
    if manifest.arch != selection_arch {
        return Err(format!(
            "staged manifest arch '{}' does not match target arch '{}'",
            manifest.arch.as_str(),
            selection_arch.as_str()
        ));
    }
    let manifest_pubkey = decode_hex32(&manifest.index_pubkey)
        .map_err(|e| format!("staged manifest index_pubkey: {e}"))?;
    let pubkey = match trust_pubkey.trust_choice()? {
        Some(pinned) => {
            if pinned != manifest_pubkey {
                return Err(format!(
                    "staged manifest index_pubkey {} does not match pinned trust key {}",
                    manifest.index_pubkey,
                    encode_hex(&pinned)
                ));
            }
            pinned
        }
        None => manifest_pubkey,
    };

    let index_path = stage_dir.join(INDEX_FILE);
    let index_bytes =
        fs::read(&index_path).map_err(|e| format!("staged index {}: {e}", index_path.display()))?;
    let actual_blake3 = blake3_hex(&index_bytes);
    if actual_blake3 != manifest.index_blake3 {
        return Err(format!(
            "staged pkgs.idx BLAKE3 {} does not match manifest {}",
            actual_blake3, manifest.index_blake3
        ));
    }
    let index_text = std::str::from_utf8(&index_bytes)
        .map_err(|_| "staged pkgs.idx is not valid UTF-8".to_owned())?;
    let index = PkgIndex::parse_and_verify(index_text, &pubkey)
        .map_err(|e| format!("staged pkgs.idx verification failed: {e}"))?;
    if index.arch != selection_arch {
        return Err(format!(
            "staged pkgs.idx arch '{}' does not match target arch '{}'",
            index.arch.as_str(),
            selection_arch.as_str()
        ));
    }
    let resolved = selection
        .resolve_against(&index)
        .map_err(|e| format!("staged closure resolution failed: {e}"))?;
    let expected_packages = staged_packages_from_resolved(&resolved);
    if manifest.packages != expected_packages {
        return Err(describe_package_manifest_mismatch(&expected_packages, &manifest.packages));
    }

    let store_dir = stage_dir.join(STORE_DIR);
    let mut blobs = 0usize;
    let mut bytes_verified = 0u64;
    let scores: BTreeSet<&str> = expected_packages.iter().map(|p| p.score_hex.as_str()).collect();
    for score in scores {
        let blob_path = store_dir.join(score);
        if !blob_path.is_file() {
            return Err(format!("missing staged blob {score} at {}", blob_path.display()));
        }
        let (actual_hash, len) = hash_file(&blob_path)?;
        if encode_hex(&actual_hash) != score {
            return Err(format!(
                "staged blob {} BLAKE3 mismatch: expected {}, got {}",
                blob_path.display(),
                score,
                encode_hex(&actual_hash)
            ));
        }
        let score_packages: Vec<StagedPackage> =
            expected_packages.iter().filter(|p| p.score_hex == score).cloned().collect();
        validate_source_trees_in(&blob_path, &score_packages)?;
        blobs += 1;
        bytes_verified = bytes_verified.saturating_add(len);
    }

    Ok(VerifyReport {
        arch: selection_arch,
        index_blake3: actual_blake3,
        index_pubkey: encode_hex(&pubkey),
        packages: expected_packages,
        blobs,
        bytes_verified,
    })
}

/// Lightweight reachability probe for the selected package source.  It only
/// checks transport/index availability; full signature and blob verification
/// happens in [`stage_packages`].
pub fn probe_source(source: &PackageSource) -> Result<(), String> {
    let options = StageOptions::default();
    let client = SourceClient::new(source, &options)?;
    let bytes = client.index_bytes(&options)?;
    if bytes.is_empty() {
        return Err("package source index is empty".to_owned());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Manifest helpers
// ---------------------------------------------------------------------------

fn staged_packages_from_resolved(resolved: &ResolvedGenerationPackages) -> Vec<StagedPackage> {
    let mut map: BTreeMap<(String, String, String, String), StagedPackage> = BTreeMap::new();
    for (layer, list) in
        [("initrd", &resolved.initrd), ("system", &resolved.system), ("source", &resolved.source)]
    {
        for pkg in list {
            let score_hex = pkg.score_hex();
            let tree_root =
                if pkg.tree_root.is_empty() { None } else { Some(pkg.tree_root.clone()) };
            map.entry((layer.to_owned(), pkg.name.clone(), pkg.version.clone(), score_hex.clone()))
                .or_insert_with(|| StagedPackage {
                    layer: layer.to_owned(),
                    name: pkg.name.clone(),
                    version: pkg.version.clone(),
                    score_hex,
                    tree_root,
                });
        }
    }
    let mut out: Vec<StagedPackage> = map.into_values().collect();
    out.sort_by_key(StagedPackage::manifest_line);
    out
}

fn format_manifest(
    arch: PkgArch,
    index_blake3: &str,
    index_pubkey: &str,
    packages: &[StagedPackage],
) -> String {
    let mut lines: Vec<String> = packages.iter().map(StagedPackage::manifest_line).collect();
    lines.sort();
    lines.dedup();
    let mut out = String::new();
    out.push_str(MANIFEST_HEADER);
    out.push('\n');
    out.push_str(&format!("arch={}\n", arch.as_str()));
    out.push_str(&format!("index_blake3={index_blake3}\n"));
    out.push_str(&format!("index_pubkey={index_pubkey}\n"));
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

struct ParsedManifest {
    arch: PkgArch,
    index_blake3: String,
    index_pubkey: String,
    packages: Vec<StagedPackage>,
}

fn parse_manifest(text: &str) -> Result<ParsedManifest, String> {
    if text.contains('\r') {
        return Err("staged manifest contains CR bytes".to_owned());
    }
    let lines: Vec<&str> = text.lines().collect();
    if lines.first().copied() != Some(MANIFEST_HEADER) {
        return Err(format!("staged manifest: first line must be '{MANIFEST_HEADER}'"));
    }
    if lines.len() < 4 {
        return Err("staged manifest is truncated".to_owned());
    }
    let arch_text = lines[1]
        .strip_prefix("arch=")
        .ok_or_else(|| "staged manifest: line 2 must be arch=<amd64|arm64|riscv64>".to_owned())?;
    let arch = PkgArch::parse(arch_text)
        .ok_or_else(|| format!("staged manifest: unknown arch '{arch_text}'"))?;
    let index_blake3 = lines[2]
        .strip_prefix("index_blake3=")
        .ok_or_else(|| "staged manifest: line 3 must be index_blake3=<64hex>".to_owned())?
        .to_owned();
    verify_hex64(&index_blake3).map_err(|e| format!("staged manifest index_blake3: {e}"))?;
    let index_pubkey = lines[3]
        .strip_prefix("index_pubkey=")
        .ok_or_else(|| "staged manifest: line 4 must be index_pubkey=<64hex>".to_owned())?
        .to_owned();
    verify_hex64(&index_pubkey).map_err(|e| format!("staged manifest index_pubkey: {e}"))?;

    let mut packages = Vec::new();
    let mut previous: Option<String> = None;
    for line in &lines[4..] {
        let rest = line
            .strip_prefix("package=")
            .ok_or_else(|| format!("staged manifest: unexpected line '{line}'"))?;
        let fields: Vec<&str> = rest.split('\t').collect();
        if fields.len() != 5 {
            return Err(format!(
                "staged manifest: package line must have 5 tab-separated fields: '{line}'"
            ));
        }
        let layer = fields[0];
        if !matches!(layer, "initrd" | "system" | "source") {
            return Err(format!("staged manifest: unknown package layer '{layer}'"));
        }
        let name = fields[1];
        let version = fields[2];
        if name.is_empty() || name.chars().any(|c| c.is_whitespace() || c == '/') {
            return Err(format!("staged manifest: invalid package name '{name}'"));
        }
        if version.is_empty() || version.chars().any(char::is_whitespace) {
            return Err(format!("staged manifest: invalid package version '{version}'"));
        }
        let score_hex = fields[3].to_owned();
        verify_hex64(&score_hex).map_err(|e| format!("staged manifest score for {name}: {e}"))?;
        let tree_root = if fields[4] == "-" {
            None
        } else {
            verify_hex64(fields[4])
                .map_err(|e| format!("staged manifest tree_root for {name}: {e}"))?;
            Some(fields[4].to_owned())
        };
        if let Some(prev) = &previous
            && prev.as_str() >= *line
        {
            return Err("staged manifest: package lines are not sorted uniquely".to_owned());
        }
        previous = Some((*line).to_owned());
        packages.push(StagedPackage {
            layer: layer.to_owned(),
            name: name.to_owned(),
            version: version.to_owned(),
            score_hex,
            tree_root,
        });
    }
    Ok(ParsedManifest { arch, index_blake3, index_pubkey, packages })
}

fn describe_package_manifest_mismatch(
    expected: &[StagedPackage],
    actual: &[StagedPackage],
) -> String {
    let expected_lines: BTreeSet<String> =
        expected.iter().map(StagedPackage::manifest_line).collect();
    let actual_lines: BTreeSet<String> = actual.iter().map(StagedPackage::manifest_line).collect();
    let missing: Vec<&String> = expected_lines.difference(&actual_lines).collect();
    let extra: Vec<&String> = actual_lines.difference(&expected_lines).collect();
    let mut text = format!(
        "staged manifest packages disagree with closure resolution: expected {} package(s), manifest has {}",
        expected.len(),
        actual.len()
    );
    if let Some(line) = missing.first() {
        text.push_str(&format!("; missing '{line}'"));
    }
    if let Some(line) = extra.first() {
        text.push_str(&format!("; unexpected '{line}'"));
    }
    text
}

fn verify_hex64(text: &str) -> Result<(), String> {
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "expected 64 hex characters, got '{}'",
            text.chars().take(72).collect::<String>()
        ));
    }
    decode_hex32(&text.to_ascii_lowercase()).map(|_| ()).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Blob/file helpers
// ---------------------------------------------------------------------------

fn part_path(store_dir: &Path, score: &str) -> PathBuf {
    store_dir.join(format!("{score}{PART_SUFFIX}"))
}

fn file_len(path: &Path) -> Option<u64> {
    fs::metadata(path).ok().map(|meta| meta.len())
}

fn hash_file(path: &Path) -> Result<([u8; 32], u64), String> {
    let mut file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut hasher = Blake3::new();
    let mut buf = [0u8; IO_CHUNK];
    let mut len = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        len = len.saturating_add(n as u64);
    }
    Ok((hasher.finalize(), len))
}

fn validate_source_trees_in(path: &Path, packages: &[StagedPackage]) -> Result<(), String> {
    let needs_tree = packages.iter().any(|pkg| pkg.layer == "source" || pkg.tree_root.is_some());
    if !needs_tree {
        return Ok(());
    }
    let data = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let tree = SourceTree::parse(&data)
        .map_err(|e| format!("source tree blob {}: {e}", path.display()))?;
    let root = tree.root_hex();
    for pkg in packages {
        if pkg.layer != "source" && pkg.tree_root.is_none() {
            continue;
        }
        let declared = pkg
            .tree_root
            .as_deref()
            .ok_or_else(|| format!("source package {} has no tree_root", pkg.name))?;
        if declared != pkg.score_hex {
            return Err(format!(
                "source package {} tree_root {} does not match score {}",
                pkg.name, declared, pkg.score_hex
            ));
        }
        if root != declared {
            return Err(format!(
                "source tree blob for {} parses to root {} but index pins {}",
                pkg.name, root, declared
            ));
        }
    }
    Ok(())
}

fn verify_existing_blob(
    path: &Path,
    score: &str,
    packages: &[StagedPackage],
) -> Result<(), String> {
    let (actual, _) = hash_file(path)?;
    if encode_hex(&actual) != score {
        return Err(format!(
            "cached blob {} BLAKE3 mismatch: expected {}, got {}",
            path.display(),
            score,
            encode_hex(&actual)
        ));
    }
    validate_source_trees_in(path, packages)
}

fn sync_file(path: &Path) -> Result<(), String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("open {} for sync: {e}", path.display()))?;
    file.sync_all().map_err(|e| format!("sync {}: {e}", path.display()))
}

fn sync_dir(path: &Path) {
    if let Ok(dir) = File::open(path) {
        let _ = dir.sync_all();
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp = parent.join(format!(".{name}.tmp"));
    let _ = fs::remove_file(&temp);
    {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&temp)
            .map_err(|e| format!("create {}: {e}", temp.display()))?;
        file.write_all(bytes).map_err(|e| format!("write {}: {e}", temp.display()))?;
        file.flush().map_err(|e| format!("flush {}: {e}", temp.display()))?;
        file.sync_all().map_err(|e| format!("sync {}: {e}", temp.display()))?;
    }
    if path.exists() {
        fs::remove_file(path).map_err(|e| format!("remove old {}: {e}", path.display()))?;
    }
    fs::rename(&temp, path).map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!("rename {} -> {}: {e}", temp.display(), path.display())
    })?;
    sync_dir(parent);
    Ok(())
}

struct StageLock {
    path: PathBuf,
}

impl StageLock {
    fn acquire(stage_dir: &Path) -> Result<Self, String> {
        let path = stage_dir.join(STAGE_LOCK_FILE);
        match OpenOptions::new().create_new(true).write(true).open(&path) {
            Ok(mut file) => {
                let _ = writeln!(file, "pid={}", std::process::id());
                let _ = file.flush();
                Ok(Self { path })
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
                "staging directory {} is locked by another process ({})",
                stage_dir.display(),
                path.display()
            )),
            Err(e) => Err(format!("create stage lock {}: {e}", path.display())),
        }
    }
}

impl Drop for StageLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct SpaceBudget {
    available: Option<u64>,
    charged: u64,
}

impl SpaceBudget {
    fn charge(&mut self, bytes: u64, stage_dir: &Path) -> Result<(), String> {
        if let Some(available) = self.available {
            let next = self.charged.saturating_add(bytes);
            if next > available {
                return Err(format!(
                    "insufficient free space in {}: need at least {next} bytes, available {available} bytes",
                    stage_dir.display()
                ));
            }
            self.charged = next;
        }
        Ok(())
    }

    fn remaining(&self) -> Option<u64> {
        self.available.map(|available| available.saturating_sub(self.charged))
    }
}

/// Parse the `#c/swap` status text for free managed memory: the `user`
/// line is `<used>/<total>` 4 KiB frames and the preceding `pagesize`
/// line gives the frame size.
pub fn parse_swap_free_bytes(text: &str) -> Option<u64> {
    let mut pagesize = None;
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 2 {
            continue;
        }
        match fields[1] {
            "pagesize" => pagesize = fields[0].parse::<u64>().ok().filter(|v| *v > 0),
            "user" => {
                let (used, total) = fields[0].split_once('/')?;
                let used = used.parse::<u64>().ok()?;
                let total = total.parse::<u64>().ok()?;
                let pagesize = pagesize?;
                return Some(total.saturating_sub(used).saturating_mul(pagesize));
            }
            _ => {}
        }
    }
    None
}

/// Best-effort free-space probe used when no injected value is supplied.
/// On r9, `ramfs` has no statfs: the kernel's `#c/swap` user-frame
/// counters measure free managed memory.  On the host, fall back to
/// `df -k -P`.
pub fn probe_free_space(path: &Path) -> Option<u64> {
    for swap in ["/dev/swap", "#c/swap"] {
        if let Ok(text) = fs::read_to_string(swap)
            && let Some(bytes) = parse_swap_free_bytes(&text)
        {
            return Some(bytes);
        }
    }
    let output = std::process::Command::new("df").arg("-k").arg("-P").arg(path).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().rev().find(|line| !line.trim().is_empty())?;
    let fields: Vec<&str> = line.split_whitespace().collect();
    if fields.len() < 4 {
        return None;
    }
    let available_kib = fields[3].parse::<u64>().ok()?;
    Some(available_kib.saturating_mul(1024))
}

// ---------------------------------------------------------------------------
// Source clients: local, Venti CAS directory, HTTP/HTTPS
// ---------------------------------------------------------------------------

enum SourceClient {
    Local { root: PathBuf },
    Venti { index_path: PathBuf, store_dir: PathBuf },
    Remote(RemoteClient),
}

enum BlobHandle {
    Local(PathBuf),
    Remote { url: HttpUrl },
}

struct FetchResult {
    bytes_written: u64,
}

impl SourceClient {
    fn new(source: &PackageSource, options: &StageOptions) -> Result<Self, String> {
        Ok(match source {
            PackageSource::Local { root } => Self::Local { root: root.clone() },
            PackageSource::Venti { index_path, store_dir } => {
                Self::Venti { index_path: index_path.clone(), store_dir: store_dir.clone() }
            }
            PackageSource::Remote { base_url, tls } => {
                Self::Remote(RemoteClient::new(base_url, tls, options.http_timeout_secs)?)
            }
        })
    }

    fn index_bytes(&self, options: &StageOptions) -> Result<Vec<u8>, String> {
        match self {
            Self::Local { root } => {
                let path = root.join(INDEX_FILE);
                fs::read(&path).map_err(|e| format!("package source index {}: {e}", path.display()))
            }
            Self::Venti { index_path, .. } => fs::read(index_path)
                .map_err(|e| format!("package source index {}: {e}", index_path.display())),
            Self::Remote(client) => client.fetch_index(options),
        }
    }

    fn resolve_blob(&self, score: &str) -> Result<BlobHandle, String> {
        match self {
            Self::Local { root } => {
                for relative in [
                    format!("{STORE_DIR}/{score}"),
                    format!("store/{score}"),
                    format!("venti/{score}"),
                ] {
                    let path = root.join(&relative);
                    if path.is_file() {
                        return Ok(BlobHandle::Local(path));
                    }
                }
                Err(format!(
                    "source blob {score} missing under {} ({STORE_DIR}/, store/ or venti/)",
                    root.display()
                ))
            }
            Self::Venti { store_dir, .. } => {
                let path = store_dir.join(score);
                if path.is_file() {
                    Ok(BlobHandle::Local(path))
                } else {
                    Err(format!("source blob {score} missing at {}", path.display()))
                }
            }
            Self::Remote(client) => Ok(BlobHandle::Remote { url: client.blob_url(score)? }),
        }
    }

    fn declared_size(
        &self,
        handle: &BlobHandle,
        score: &str,
        options: &StageOptions,
    ) -> Result<Option<u64>, String> {
        match (self, handle) {
            (_, BlobHandle::Local(path)) => fs::metadata(path)
                .map(|meta| Some(meta.len()))
                .map_err(|e| format!("stat source blob {}: {e}", path.display())),
            (Self::Remote(client), BlobHandle::Remote { url }) => {
                client.declared_blob_size(url, score, options)
            }
            _ => Err("internal source/blob mismatch".to_owned()),
        }
    }

    fn fetch_to_part(
        &self,
        handle: &BlobHandle,
        score: &str,
        part: &Path,
        write_budget: Option<u64>,
        options: &StageOptions,
    ) -> Result<FetchResult, String> {
        match (self, handle) {
            (_, BlobHandle::Local(path)) => fetch_local(path, part, write_budget),
            (Self::Remote(client), BlobHandle::Remote { url }) => {
                client.fetch_blob(url, score, part, write_budget, options)
            }
            _ => Err("internal source/blob mismatch".to_owned()),
        }
    }
}

fn fetch_local(
    source: &Path,
    part: &Path,
    write_budget: Option<u64>,
) -> Result<FetchResult, String> {
    let total = fs::metadata(source)
        .map_err(|e| format!("stat source blob {}: {e}", source.display()))?
        .len();
    let mut existing = file_len(part).unwrap_or(0);
    if existing > total {
        let _ = fs::remove_file(part);
        existing = 0;
    }
    let mut input =
        File::open(source).map_err(|e| format!("open source blob {}: {e}", source.display()))?;
    input
        .seek(SeekFrom::Start(existing))
        .map_err(|e| format!("seek source blob {}: {e}", source.display()))?;
    let mut out = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(part)
        .map_err(|e| format!("open partial {}: {e}", part.display()))?;
    out.seek(SeekFrom::Start(existing))
        .map_err(|e| format!("seek partial {}: {e}", part.display()))?;
    out.set_len(existing).map_err(|e| format!("truncate partial {}: {e}", part.display()))?;
    let mut written = 0u64;
    let mut buf = [0u8; IO_CHUNK];
    loop {
        let n = input
            .read(&mut buf)
            .map_err(|e| format!("read source blob {}: {e}", source.display()))?;
        if n == 0 {
            break;
        }
        if let Some(max) = write_budget
            && written.saturating_add(n as u64) > max
        {
            let _ = out.flush();
            let _ = out.sync_data();
            return Err(format!(
                "insufficient free space in staging directory while copying {} (needed {} more bytes)",
                source.display(),
                written + n as u64
            ));
        }
        out.write_all(&buf[..n]).map_err(|e| format!("write partial {}: {e}", part.display()))?;
        written = written.saturating_add(n as u64);
    }
    out.flush().map_err(|e| format!("flush partial {}: {e}", part.display()))?;
    out.sync_all().map_err(|e| format!("sync partial {}: {e}", part.display()))?;
    let final_len =
        out.metadata().map_err(|e| format!("stat partial {}: {e}", part.display()))?.len();
    if final_len != total {
        return Err(format!(
            "source blob {} changed while copying (expected {total} bytes, have {final_len})",
            source.display()
        ));
    }
    Ok(FetchResult { bytes_written: written })
}

// ---------------------------------------------------------------------------
// Minimal HTTP/1.1 client with Range resume and TLS via rustls
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct HttpUrl {
    scheme: String,
    host: String,
    port: u16,
    path: String,
}

impl HttpUrl {
    fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("package source URL is empty".to_owned());
        }
        if text.bytes().any(|b| b <= 0x20 || b == 0x7f) {
            return Err("package source URL contains whitespace/control bytes".to_owned());
        }
        let (scheme, rest) = text
            .split_once("://")
            .ok_or_else(|| "package source URL must start with http:// or https://".to_owned())?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(format!("unsupported package source URL scheme '{scheme}'"));
        }
        if rest.contains('?') || rest.contains('#') {
            return Err("package source URL must not contain a query or fragment".to_owned());
        }
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        if authority.contains('@') {
            return Err("package source URL must not contain credentials".to_owned());
        }
        if authority.is_empty() {
            return Err("package source URL has no host".to_owned());
        }
        let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
            let end = rest.find(']').ok_or_else(|| "bad IPv6 URL host".to_owned())?;
            let host = rest[..end].to_owned();
            let after = &rest[end + 1..];
            let port = if after.is_empty() {
                None
            } else if let Some(port) = after.strip_prefix(':') {
                Some(port.parse::<u16>().map_err(|_| "bad URL port".to_owned())?)
            } else {
                return Err("bad IPv6 URL authority".to_owned());
            };
            (host, port)
        } else {
            match authority.rsplit_once(':') {
                Some((host, port))
                    if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() =>
                {
                    let port = port.parse::<u16>().map_err(|_| "bad URL port".to_owned())?;
                    (host.to_owned(), Some(port))
                }
                _ => (authority.to_owned(), None),
            }
        };
        if host.is_empty() {
            return Err("package source URL has no host".to_owned());
        }
        if port == Some(0) {
            return Err("package source URL port must not be 0".to_owned());
        }
        let default_port = if scheme == "https" { 443 } else { 80 };
        let path = if path.is_empty() { "/".to_owned() } else { path.to_owned() };
        Ok(Self { scheme, host, port: port.unwrap_or(default_port), path })
    }

    fn host_header(&self) -> String {
        let default = if self.scheme == "https" { 443 } else { 80 };
        if self.port == default {
            if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() }
        } else if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn path_with(&self, path: &str) -> Self {
        let mut next = self.clone();
        next.path = if path.is_empty() { "/".to_owned() } else { path.to_owned() };
        next
    }

    fn to_text(&self) -> String {
        format!("{}://{}{}", self.scheme, self.host_header(), self.path)
    }
}

fn parse_http_url(text: &str) -> Result<HttpUrl, String> {
    HttpUrl::parse(text)
}

struct RemoteClient {
    base: HttpUrl,
    index_url: HttpUrl,
    blob_base_path: String,
    tls: TlsOptions,
    timeout_secs: u64,
}

impl RemoteClient {
    fn new(base_url: &str, tls: &TlsOptions, timeout_secs: u64) -> Result<Self, String> {
        let base = HttpUrl::parse(base_url)?;
        let base_path = base.path.trim_end_matches('/');
        let (index_path, blob_base_path) = if base_path.ends_with(".idx") {
            let parent = match base_path.rsplit_once('/') {
                Some((parent, _)) => parent,
                None => "",
            };
            (base_path.to_owned(), format!("{parent}/{STORE_DIR}"))
        } else {
            (format!("{base_path}/{INDEX_FILE}"), format!("{base_path}/{STORE_DIR}"))
        };
        let normalized_index =
            if index_path.starts_with('/') { index_path } else { format!("/{index_path}") };
        let normalized_blob = if blob_base_path.starts_with('/') {
            blob_base_path
        } else {
            format!("/{blob_base_path}")
        };
        let index_url = base.path_with(&normalized_index);
        Ok(Self {
            base,
            index_url,
            blob_base_path: normalized_blob.trim_end_matches('/').to_owned(),
            tls: tls.clone(),
            timeout_secs: timeout_secs.max(1),
        })
    }

    fn blob_url(&self, score: &str) -> Result<HttpUrl, String> {
        parse_score_filename(score)?;
        Ok(self.base.path_with(&format!("{}/{score}", self.blob_base_path)))
    }

    fn fetch_index(&self, _options: &StageOptions) -> Result<Vec<u8>, String> {
        let mut reader = self.open_get(&self.index_url, &[])?;
        let head = read_head(&mut reader)?;
        if head.status != 200 {
            return Err(format!(
                "package source index {}: HTTP {} {}",
                self.index_url.to_text(),
                head.status,
                head.reason
            ));
        }
        let mode = body_mode(&head)?;
        let mut body = Vec::new();
        consume_body(&mut reader, mode, &mut |chunk| {
            if body.len().saturating_add(chunk.len()) > MAX_INDEX_BYTES {
                return Err(format!(
                    "package source index {}: larger than {MAX_INDEX_BYTES} bytes",
                    self.index_url.to_text()
                ));
            }
            body.extend_from_slice(chunk);
            Ok(())
        })?;
        Ok(body)
    }

    fn declared_blob_size(
        &self,
        url: &HttpUrl,
        score: &str,
        _options: &StageOptions,
    ) -> Result<Option<u64>, String> {
        let mut stream = self.connect(url)?;
        let request = format!(
            "HEAD {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: r9-inst/1.0\r\nAccept: */*\r\nConnection: close\r\n\r\n",
            url.path,
            url.host_header()
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|e| format!("package source {}: {e}", url.to_text()))?;
        stream.flush().map_err(|e| format!("package source {}: {e}", url.to_text()))?;
        let mut reader = BufReader::new(stream);
        let head = read_head(&mut reader)?;
        match head.status {
            200 => {
                if let Some(len) = head.header("content-length") {
                    let len = len
                        .parse::<u64>()
                        .map_err(|_| format!("package source blob {score}: bad Content-Length"))?;
                    Ok(Some(len))
                } else {
                    Ok(None)
                }
            }
            204 => Ok(Some(0)),
            // Servers that do not implement HEAD (or hide it behind 404/403)
            // are allowed: GET below still reports a missing blob or streams
            // the declared body length.
            400 | 403 | 404 | 405 | 410 | 501 => Ok(None),
            status => Err(format!(
                "package source blob {score} HEAD {}: HTTP {status} {}",
                url.to_text(),
                head.reason
            )),
        }
    }

    fn fetch_blob(
        &self,
        url: &HttpUrl,
        score: &str,
        part: &Path,
        write_budget: Option<u64>,
        _options: &StageOptions,
    ) -> Result<FetchResult, String> {
        let mut existing = file_len(part).unwrap_or(0);
        let mut retried_range = false;
        loop {
            let use_range = existing > 0;
            let mut stream = self.connect(url)?;
            let mut request = format!(
                "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: r9-inst/1.0\r\nAccept: */*\r\nConnection: close\r\n",
                url.path,
                url.host_header()
            );
            if use_range {
                request.push_str(&format!("Range: bytes={existing}-\r\n"));
            }
            request.push_str("\r\n");
            stream
                .write_all(request.as_bytes())
                .map_err(|e| format!("package source blob {score} GET {}: {e}", url.to_text()))?;
            stream
                .flush()
                .map_err(|e| format!("package source blob {score} GET {}: {e}", url.to_text()))?;
            let mut reader = BufReader::new(stream);
            let head = read_head(&mut reader)?;
            let (start, mode) = match head.status {
                200 => (0u64, body_mode(&head)?),
                206 => {
                    let range = head.header("content-range").ok_or_else(|| {
                        format!("package source blob {score}: HTTP 206 without Content-Range")
                    })?;
                    let (range_start, range_end, total) = parse_content_range(range)
                        .map_err(|e| format!("package source blob {score}: {e}"))?;
                    if range_start != existing {
                        if use_range && !retried_range {
                            retried_range = true;
                            let _ = fs::remove_file(part);
                            existing = 0;
                            continue;
                        }
                        return Err(format!(
                            "package source blob {score}: server resumed at byte {range_start}, expected {existing}"
                        ));
                    }
                    if range_end < range_start || range_end >= total {
                        return Err(format!(
                            "package source blob {score}: invalid Content-Range '{range}'"
                        ));
                    }
                    let expected = range_end - range_start + 1;
                    if let Some(cl) = head.header("content-length")
                        && cl.parse::<u64>().ok() != Some(expected)
                    {
                        return Err(format!(
                            "package source blob {score}: Content-Length {cl} disagrees with Content-Range '{range}'"
                        ));
                    }
                    (range_start, BodyMode::Exact(expected))
                }
                416 => {
                    if existing > 0 && !retried_range {
                        retried_range = true;
                        let _ = fs::remove_file(part);
                        existing = 0;
                        continue;
                    }
                    return Err(format!(
                        "package source blob {score}: HTTP 416 Range Not Satisfiable"
                    ));
                }
                404 | 410 => {
                    return Err(format!(
                        "package source blob {score} not found at {} (HTTP {})",
                        url.to_text(),
                        head.status
                    ));
                }
                status => {
                    return Err(format!(
                        "package source blob {score} GET {}: HTTP {status} {}",
                        url.to_text(),
                        head.reason
                    ));
                }
            };
            let result = write_body_to_part(&mut reader, mode, part, start, write_budget);
            return match result {
                Ok(written) => Ok(FetchResult { bytes_written: written }),
                Err(error) => Err(format!("package source blob {score}: {error}")),
            };
        }
    }

    fn connect(&self, url: &HttpUrl) -> Result<HttpStream, String> {
        let socket = TcpStream::connect((url.host.as_str(), url.port))
            .map_err(|e| format!("package source {}:{} unreachable: {e}", url.host, url.port))?;
        let timeout = Duration::from_secs(self.timeout_secs);
        let _ = socket.set_read_timeout(Some(timeout));
        let _ = socket.set_write_timeout(Some(timeout));
        if url.scheme == "http" {
            return Ok(HttpStream::Plain(socket));
        }
        let config = tls_client_config(&self.tls)?;
        let server_name = ServerName::try_from(url.host.clone())
            .map_err(|e| format!("invalid TLS server name '{}': {e}", url.host))?;
        let connection = ClientConnection::new(Arc::new(config), server_name)
            .map_err(|e| format!("TLS handshake setup: {e}"))?;
        Ok(HttpStream::Tls(Box::new(StreamOwned::new(connection, socket))))
    }

    fn open_get(
        &self,
        url: &HttpUrl,
        extra_headers: &[(&str, &str)],
    ) -> Result<BufReader<HttpStream>, String> {
        let mut stream = self.connect(url)?;
        let mut request = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: r9-inst/1.0\r\nAccept: */*\r\nConnection: close\r\n",
            url.path,
            url.host_header()
        );
        for (name, value) in extra_headers {
            request.push_str(name);
            request.push_str(": ");
            request.push_str(value);
            request.push_str("\r\n");
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .map_err(|e| format!("package source {}: {e}", url.host_header()))?;
        stream.flush().map_err(|e| format!("package source {}: {e}", url.host_header()))?;
        Ok(BufReader::new(stream))
    }
}

fn parse_score_filename(score: &str) -> Result<(), String> {
    if score.len() != 64 || !score.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(format!("invalid blob score filename '{score}'"));
    }
    Ok(())
}

fn tls_client_config(tls: &TlsOptions) -> Result<ClientConfig, String> {
    let store = roots_store(tls)?;
    Ok(ClientConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS configuration: {e}"))?
        .with_root_certificates(store)
        .with_no_client_auth())
}

fn roots_store(tls: &TlsOptions) -> Result<RootCertStore, String> {
    let paths: Vec<PathBuf> = match &tls.trust {
        TlsTrust::RootsPem(path) => vec![path.clone()],
        TlsTrust::DefaultRoots => {
            DEFAULT_ROOT_PATHS.iter().map(PathBuf::from).filter(|path| path.is_file()).collect()
        }
    };
    if paths.is_empty() {
        return Err(
            "https package source needs a TLS trust root: pass TlsOptions::roots_pem(path) \
             or install a CA bundle at /sys/lib/tls/ca.pem"
                .to_owned(),
        );
    }
    let mut store = RootCertStore::empty();
    for path in paths {
        let data =
            fs::read(&path).map_err(|e| format!("TLS trust root {}: {e}", path.display()))?;
        if data.starts_with(b"-----BEGIN") {
            let mut reader = BufReader::new(&data[..]);
            let mut count = 0usize;
            for cert in rustls_pemfile::certs(&mut reader) {
                let cert = cert.map_err(|e| format!("TLS trust root {}: {e}", path.display()))?;
                store.add(cert).map_err(|e| format!("TLS trust root {}: {e}", path.display()))?;
                count += 1;
            }
            if count == 0 {
                return Err(format!("TLS trust root {}: no certificates", path.display()));
            }
        } else {
            store
                .add(CertificateDer::from(data))
                .map_err(|e| format!("TLS trust root {}: {e}", path.display()))?;
        }
    }
    Ok(store)
}

enum HttpStream {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Read for HttpStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.read(buf),
            Self::Tls(stream) => stream.read(buf),
        }
    }
}

impl Write for HttpStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.write(buf),
            Self::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(stream) => stream.flush(),
            Self::Tls(stream) => stream.flush(),
        }
    }
}

#[derive(Debug)]
struct HttpHead {
    status: u16,
    reason: String,
    headers: Vec<(String, String)>,
}

impl HttpHead {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

enum BodyMode {
    Exact(u64),
    Chunked,
    Eof,
}

fn read_head(reader: &mut impl BufRead) -> Result<HttpHead, String> {
    let mut total = 0usize;
    let mut first = true;
    let mut status = 0u16;
    let mut reason = String::new();
    let mut headers = Vec::new();
    loop {
        let mut line = Vec::new();
        let n =
            reader.read_until(b'\n', &mut line).map_err(|e| format!("read HTTP response: {e}"))?;
        if n == 0 {
            return Err("connection closed before HTTP response head".to_owned());
        }
        total = total.saturating_add(n);
        if total > 64 * 1024 {
            return Err("HTTP response head too large".to_owned());
        }
        let text =
            String::from_utf8(line).map_err(|_| "HTTP response head is not UTF-8".to_owned())?;
        let trimmed = text.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if first {
                return Err("empty HTTP response".to_owned());
            }
            break;
        }
        if first {
            let mut fields = trimmed.splitn(3, ' ');
            let version = fields.next().unwrap_or("");
            if !version.starts_with("HTTP/1.") {
                return Err(format!("unsupported HTTP version '{version}'"));
            }
            status = fields
                .next()
                .and_then(|code| code.parse::<u16>().ok())
                .ok_or_else(|| "malformed HTTP status line".to_owned())?;
            reason = fields.next().unwrap_or("").to_owned();
            first = false;
        } else {
            let (name, value) =
                trimmed.split_once(':').ok_or_else(|| "malformed HTTP header".to_owned())?;
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    Ok(HttpHead { status, reason, headers })
}

fn body_mode(head: &HttpHead) -> Result<BodyMode, String> {
    if head.status == 204 || head.status == 304 {
        return Ok(BodyMode::Exact(0));
    }
    if head
        .header("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        return Ok(BodyMode::Chunked);
    }
    if let Some(length) = head.header("content-length") {
        let length = length.parse::<u64>().map_err(|_| "bad HTTP Content-Length".to_owned())?;
        return Ok(BodyMode::Exact(length));
    }
    if let Some(range) = head.header("content-range") {
        let (start, end, _) = parse_content_range(range)?;
        if end >= start {
            return Ok(BodyMode::Exact(end - start + 1));
        }
    }
    Ok(BodyMode::Eof)
}

fn parse_content_range(text: &str) -> Result<(u64, u64, u64), String> {
    let text = text.trim();
    let rest = text.strip_prefix("bytes ").ok_or_else(|| format!("bad Content-Range '{text}'"))?;
    let (span, total) =
        rest.split_once('/').ok_or_else(|| format!("bad Content-Range '{text}'"))?;
    let (start, end) = span.split_once('-').ok_or_else(|| format!("bad Content-Range '{text}'"))?;
    let start = start.parse::<u64>().map_err(|_| format!("bad Content-Range '{text}'"))?;
    let end = end.parse::<u64>().map_err(|_| format!("bad Content-Range '{text}'"))?;
    let total = total.parse::<u64>().map_err(|_| format!("bad Content-Range '{text}'"))?;
    Ok((start, end, total))
}

fn consume_body(
    reader: &mut impl BufRead,
    mode: BodyMode,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    match mode {
        BodyMode::Exact(mut remaining) => {
            let mut buf = [0u8; IO_CHUNK];
            while remaining > 0 {
                let want = remaining.min(buf.len() as u64) as usize;
                let n =
                    reader.read(&mut buf[..want]).map_err(|e| format!("read HTTP body: {e}"))?;
                if n == 0 {
                    return Err(format!("truncated HTTP body: {remaining} bytes still expected"));
                }
                sink(&buf[..n])?;
                remaining -= n as u64;
            }
            Ok(())
        }
        BodyMode::Eof => {
            let mut buf = [0u8; IO_CHUNK];
            loop {
                let n = reader.read(&mut buf).map_err(|e| format!("read HTTP body: {e}"))?;
                if n == 0 {
                    return Ok(());
                }
                sink(&buf[..n])?;
            }
        }
        BodyMode::Chunked => loop {
            let mut line = Vec::new();
            let n = reader
                .read_until(b'\n', &mut line)
                .map_err(|e| format!("read chunk header: {e}"))?;
            if n == 0 {
                return Err("truncated chunked HTTP body".to_owned());
            }
            let text =
                String::from_utf8(line).map_err(|_| "chunk size line is not UTF-8".to_owned())?;
            let size_text =
                text.trim_end_matches(['\r', '\n']).split(';').next().unwrap_or("").trim();
            if size_text.is_empty() {
                return Err("empty chunk size".to_owned());
            }
            let size = usize::from_str_radix(size_text, 16)
                .map_err(|_| format!("bad chunk size '{size_text}'"))?;
            if size == 0 {
                loop {
                    let mut trailer = Vec::new();
                    let n = reader
                        .read_until(b'\n', &mut trailer)
                        .map_err(|e| format!("read chunk trailer: {e}"))?;
                    if n == 0 {
                        break;
                    }
                    if trailer == b"\r\n" || trailer == b"\n" {
                        break;
                    }
                }
                return Ok(());
            }
            let mut remaining = size;
            let mut buf = [0u8; IO_CHUNK];
            while remaining > 0 {
                let want = remaining.min(buf.len());
                let n =
                    reader.read(&mut buf[..want]).map_err(|e| format!("read chunk body: {e}"))?;
                if n == 0 {
                    return Err(format!("truncated HTTP chunk: {remaining} bytes still expected"));
                }
                sink(&buf[..n])?;
                remaining -= n;
            }
            let mut crlf = [0u8; 2];
            reader
                .read_exact(&mut crlf)
                .map_err(|_| "truncated HTTP chunk terminator".to_owned())?;
            if &crlf != b"\r\n" {
                return Err("bad HTTP chunk terminator".to_owned());
            }
        },
    }
}

fn write_body_to_part(
    reader: &mut BufReader<HttpStream>,
    mode: BodyMode,
    part: &Path,
    start: u64,
    write_budget: Option<u64>,
) -> Result<u64, String> {
    let mut out = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(part)
        .map_err(|e| format!("open partial {}: {e}", part.display()))?;
    out.seek(SeekFrom::Start(start))
        .map_err(|e| format!("seek partial {}: {e}", part.display()))?;
    out.set_len(start).map_err(|e| format!("truncate partial {}: {e}", part.display()))?;
    let mut written = 0u64;
    let mut sink = |chunk: &[u8]| -> Result<(), String> {
        if let Some(max) = write_budget
            && written.saturating_add(chunk.len() as u64) > max
        {
            return Err(format!(
                "insufficient free space in staging directory while downloading (needed {} more bytes)",
                written + chunk.len() as u64
            ));
        }
        out.write_all(chunk).map_err(|e| format!("write partial {}: {e}", part.display()))?;
        written = written.saturating_add(chunk.len() as u64);
        Ok(())
    };
    let result = consume_body(reader, mode, &mut sink);
    match result {
        Ok(()) => {
            out.flush().map_err(|e| format!("flush partial {}: {e}", part.display()))?;
            out.sync_all().map_err(|e| format!("sync partial {}: {e}", part.display()))?;
            Ok(written)
        }
        Err(error) => {
            let _ = out.flush();
            let _ = out.sync_data();
            Err(error)
        }
    }
}
