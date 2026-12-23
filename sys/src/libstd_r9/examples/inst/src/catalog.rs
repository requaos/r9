#![forbid(unsafe_code)]

//! Shared catalog facade, dependency warning/cascade types, four-layer
//! validation contracts, unit-binary reconciliation and the frozen pre-erasure
//! package staging contract.

use std::fs;
use std::path::{Path, PathBuf};

use r9_nixcfg::schema::NodeSpec;
use r9_nixcfg::{EvaluatedGeneration, pkgs};

pub use r9_nixcfg::pkgs::{
    ALL_ARCHES, AUTO_START_APPS, AutoStartAppRecord, ConditionalSourceTree, ContributorClosure,
    ContributorKind, ContributorRecord, DefaultBehavior, RoleAutoWire,
};

pub const STAGE_PKG_INDEX: &str = "pkgs.idx";
pub const STAGE_PKG_STORE: &str = "pkgs-store";
pub const STAGE_PKG_VERIFIED: &str = "pkgs.verified";
pub const STAGE_CLOSURE_MANIFEST: &str = "closure.manifest";
pub const STAGE_HARDWARE_NIX: &str = "hardware.nix";
pub const STAGE_CONFIGURATION_NIX: &str = "configuration.nix";
pub const VERIFIED_MARKER_HEADER: &str = "R9PKGVERIFY1";
pub const CLOSURE_MANIFEST_HEADER: &str = "R9INSTCLOSURE1";

pub fn contributors() -> &'static [ContributorRecord] {
    pkgs::CONTRIBUTORS
}

pub fn auto_start_apps() -> &'static [AutoStartAppRecord] {
    pkgs::AUTO_START_APPS
}

pub fn lookup_contributor(id: &str) -> Option<&'static ContributorRecord> {
    pkgs::lookup_contributor(id)
}

pub fn lookup_auto_start_app(id: &str) -> Option<&'static AutoStartAppRecord> {
    pkgs::lookup_auto_start_app(id)
}

pub fn contributors_requiring_package(package: &str) -> Vec<&'static ContributorRecord> {
    pkgs::contributors_requiring_package(package)
}

pub fn contributors_requiring_source_tree(tree: &str) -> Vec<&'static ContributorRecord> {
    pkgs::contributors_requiring_source_tree(tree)
}

pub fn contributors_requiring_binary(bin: &str) -> Vec<&'static ContributorRecord> {
    pkgs::contributors_requiring_binary(bin)
}

pub fn package_for_bin(bin: &str) -> Option<&'static pkgs::PackageRecord> {
    pkgs::package_for_bin(bin)
}

pub fn contributor_closure(enabled: &[&str]) -> ContributorClosure {
    pkgs::contributor_closure(enabled)
}

pub fn selected_auto_start_contributors(enabled: &[&str]) -> Vec<&'static AutoStartAppRecord> {
    AUTO_START_APPS
        .iter()
        .filter(|app| enabled.contains(&app.id))
        .collect()
}

pub fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        many => {
            let (last, rest) = many.split_last().expect("non-empty");
            format!("{} and {last}", rest.join(", "))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyWarning {
    pub package: String,
    pub affected_services: Vec<String>,
    pub affected_auto_start: Vec<String>,
    pub message: String,
}

impl std::fmt::Display for DependencyWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DependencyWarning {}

pub fn dependency_warning_message(
    package: &str,
    affected_services: &[String],
    affected_auto_start: &[String],
) -> String {
    match (affected_services.is_empty(), affected_auto_start.is_empty()) {
        (false, false) => format!(
            "Deselecting this program also deselects services {} and removes auto-start entries {}. Continue?",
            join_names(affected_services),
            join_names(affected_auto_start)
        ),
        (false, true) => format!(
            "Deselecting this program also deselects services {}. Continue?",
            join_names(affected_services)
        ),
        (true, false) => format!(
            "Deselecting this program also removes auto-start entries {}. Continue?",
            join_names(affected_auto_start)
        ),
        (true, true) => format!("Deselect program '{package}'?"),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeselectionOutcome {
    pub package: String,
    pub deselected_services: Vec<String>,
    pub removed_auto_start: Vec<String>,
    pub removed_placements: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageRow {
    pub name: String,
    pub layer: &'static str,
    pub selected: bool,
    pub explicit: bool,
    pub inherited: bool,
    pub required_by: Vec<String>,
    pub catalog_required_by: Vec<String>,
    pub available_on_arch: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRow {
    pub name: String,
    pub selected: bool,
    pub explicit: bool,
    pub inherited: bool,
    pub required_by: Vec<String>,
    pub catalog_required_by: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContributorRow {
    pub id: String,
    pub nix_option: String,
    pub display_name: String,
    pub description: String,
    pub kind: ContributorKind,
    pub enabled: bool,
    pub supported: bool,
    pub required_packages: Vec<String>,
    pub required_source_trees: Vec<String>,
    pub hardware: Vec<String>,
    pub arches: Vec<String>,
}

/// Layer 1: contributor closure includes every enabled contributor's
/// required packages, source trees, launch assets and topology constraints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosureValidation {
    pub errors: Vec<String>,
}

impl ClosureValidation {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }

    pub fn into_result(self) -> Result<(), String> {
        if self.errors.is_empty() { Ok(()) } else { Err(self.errors.join("\n")) }
    }
}

/// Frozen pre-erasure package closure passed to Agent G/D1.  Secrets are
/// never part of this structure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageClosure {
    pub arch: String,
    pub initrd: Vec<String>,
    pub system: Vec<String>,
    pub source_trees: Vec<String>,
    pub pkg_index: Option<String>,
    pub pkg_index_pubkey: Option<String>,
}

impl PackageClosure {
    pub fn contains_system(&self, name: &str) -> bool {
        self.system.iter().any(|item| item == name)
    }

    pub fn contains_initrd(&self, name: &str) -> bool {
        self.initrd.iter().any(|item| item == name)
    }

    pub fn contains_source(&self, name: &str) -> bool {
        self.source_trees.iter().any(|item| item == name)
    }

    pub fn all_selected_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .initrd
            .iter()
            .chain(self.system.iter())
            .chain(self.source_trees.iter())
            .cloned()
            .collect();
        names.sort();
        names.dedup();
        names
    }
}


/// Result of a successful `validate_and_stage`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedInstall {
    pub digest: String,
    pub closure: PackageClosure,
    pub contract: StagingContract,
    pub hardware_nix: String,
    pub configuration_nix: String,
}

/// A package verified by the staging client and recorded in `pkgs.verified`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedPackage {
    pub name: String,
    pub version: String,
    pub score_hex: String,
}

impl VerifiedPackage {
    pub fn new(
        name: impl Into<String>,
        version: impl Into<String>,
        score_hex: impl Into<String>,
    ) -> Self {
        Self { name: name.into(), version: version.into(), score_hex: score_hex.into() }
    }
}

/// Frozen layout under the installer's stage directory:
///
/// ```text
/// <stage_dir>/hardware.nix
/// <stage_dir>/configuration.nix
/// <stage_dir>/closure.manifest
/// <stage_dir>/pkgs.idx
/// <stage_dir>/pkgs-store/<blake3hex>
/// <stage_dir>/pkgs.verified
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagingContract {
    pub stage_dir: PathBuf,
    pub index_path: PathBuf,
    pub store_dir: PathBuf,
    pub verified_path: PathBuf,
    pub closure_path: PathBuf,
    pub hardware_nix_path: PathBuf,
    pub configuration_nix_path: PathBuf,
    pub closure: PackageClosure,
}

impl StagingContract {
    pub fn new(stage_dir: impl Into<PathBuf>, closure: PackageClosure) -> Self {
        let stage_dir = stage_dir.into();
        let index_path = stage_dir.join(STAGE_PKG_INDEX);
        let store_dir = stage_dir.join(STAGE_PKG_STORE);
        let verified_path = stage_dir.join(STAGE_PKG_VERIFIED);
        let closure_path = stage_dir.join(STAGE_CLOSURE_MANIFEST);
        let hardware_nix_path = stage_dir.join(STAGE_HARDWARE_NIX);
        let configuration_nix_path = stage_dir.join(STAGE_CONFIGURATION_NIX);
        Self {
            stage_dir,
            index_path,
            store_dir,
            verified_path,
            closure_path,
            hardware_nix_path,
            configuration_nix_path,
            closure,
        }
    }

    pub fn blob_path(&self, blake3hex: &str) -> PathBuf {
        self.store_dir.join(blake3hex)
    }

    /// Write the secret-free closure manifest (deterministic text).
    pub fn write_closure_manifest(&self) -> Result<(), String> {
        fs::create_dir_all(&self.stage_dir)
            .map_err(|error| format!("mkdir {}: {error}", self.stage_dir.display()))?;
        let mut text = String::new();
        text.push_str(CLOSURE_MANIFEST_HEADER);
        text.push('\n');
        text.push_str(&format!("arch={}\n", self.closure.arch));
        text.push_str(&format!(
            "pkgIndex={}\n",
            self.closure.pkg_index.as_deref().unwrap_or("-")
        ));
        text.push_str(&format!(
            "pkgIndexPubkey={}\n",
            self.closure.pkg_index_pubkey.as_deref().unwrap_or("-")
        ));
        text.push_str(&format!("initrd={}\n", self.closure.initrd.join(",")));
        text.push_str(&format!("system={}\n", self.closure.system.join(",")));
        text.push_str(&format!("sourceTrees={}\n", self.closure.source_trees.join(",")));
        fs::write(&self.closure_path, text)
            .map_err(|error| format!("write {}: {error}", self.closure_path.display()))
    }

    /// Agent G calls this after verifying every selected package blob.
    pub fn write_verified_marker(&self, packages: &[VerifiedPackage]) -> Result<(), String> {
        fs::create_dir_all(&self.store_dir)
            .map_err(|error| format!("mkdir {}: {error}", self.store_dir.display()))?;
        let mut text = String::new();
        text.push_str(VERIFIED_MARKER_HEADER);
        text.push('\n');
        text.push_str(&format!("arch={}\n", self.closure.arch));
        for package in packages {
            if package.name.is_empty()
                || package.version.is_empty()
                || package.name.bytes().any(|b| b.is_ascii_whitespace())
                || package.version.bytes().any(|b| b.is_ascii_whitespace())
            {
                return Err("verified package name/version must be non-empty without whitespace"
                    .to_owned());
            }
            if !is_blake3_hex(&package.score_hex) {
                return Err(format!(
                    "verified package '{}' score '{}' is not 64 hex characters",
                    package.name, package.score_hex
                ));
            }
            text.push_str(&format!(
                "pkg {} {} {}\n",
                package.name, package.version, package.score_hex
            ));
        }
        fs::write(&self.verified_path, text)
            .map_err(|error| format!("write {}: {error}", self.verified_path.display()))
    }

    pub fn read_verified_marker(&self) -> Result<Vec<VerifiedPackage>, String> {
        let text = fs::read_to_string(&self.verified_path)
            .map_err(|error| format!("read {}: {error}", self.verified_path.display()))?;
        let mut lines = text.lines();
        let Some(header) = lines.next() else {
            return Err("pkgs.verified is empty".to_owned());
        };
        if header != VERIFIED_MARKER_HEADER {
            return Err(format!(
                "pkgs.verified header is '{header}', expected '{VERIFIED_MARKER_HEADER}'"
            ));
        }
        let Some(arch_line) = lines.next() else {
            return Err("pkgs.verified is missing arch".to_owned());
        };
        let Some(arch) = arch_line.strip_prefix("arch=") else {
            return Err("pkgs.verified is missing arch= line".to_owned());
        };
        if arch != self.closure.arch {
            return Err(format!(
                "pkgs.verified arch '{}' does not match closure arch '{}'",
                arch, self.closure.arch
            ));
        }
        let mut out = Vec::new();
        for (index, line) in lines.enumerate() {
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() != 4 || parts[0] != "pkg" {
                return Err(format!("pkgs.verified line {} is malformed", index + 2));
            }
            if !is_blake3_hex(parts[3]) {
                return Err(format!(
                    "pkgs.verified line {} score is not 64 hex characters",
                    index + 2
                ));
            }
            out.push(VerifiedPackage::new(parts[1], parts[2], parts[3]));
        }
        Ok(out)
    }

    /// D1's pre-erasure check: index, verified marker and every staged blob
    /// exist, and every selected package was verified.
    pub fn validate_staged_packages(&self) -> Result<Vec<VerifiedPackage>, String> {
        let index_meta = fs::metadata(&self.index_path).map_err(|error| {
            format!("staged package index {}: {error}", self.index_path.display())
        })?;
        if !index_meta.is_file() || index_meta.len() == 0 {
            return Err(format!(
                "staged package index {} is missing or empty",
                self.index_path.display()
            ));
        }
        let store_meta = fs::metadata(&self.store_dir)
            .map_err(|error| format!("staged package store {}: {error}", self.store_dir.display()))?;
        if !store_meta.is_dir() {
            return Err(format!("staged package store {} is not a directory", self.store_dir.display()));
        }
        let verified = self.read_verified_marker()?;
        let closure_meta = fs::metadata(&self.closure_path)
            .map_err(|error| format!("staged closure manifest {}: {error}", self.closure_path.display()))?;
        if closure_meta.len() == 0 {
            return Err("staged closure manifest is empty".to_owned());
        }
        let mut verified_names: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for package in &verified {
            verified_names.insert(package.name.as_str());
            let blob = self.blob_path(&package.score_hex);
            let meta = fs::metadata(&blob)
                .map_err(|error| format!("staged package blob {}: {error}", blob.display()))?;
            if !meta.is_file() || meta.len() == 0 {
                return Err(format!("staged package blob {} is missing or empty", blob.display()));
            }
        }
        for name in self.closure.all_selected_names() {
            if !verified_names.contains(name.as_str()) {
                return Err(format!("selected package '{name}' is not listed in pkgs.verified"));
            }
        }
        Ok(verified)
    }
}

pub fn is_blake3_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub trait PackageIndexResolver {
    /// Layer 3: verify the signed index and resolve the closure against it.
    fn resolve(&self, closure: &PackageClosure, contract: &StagingContract) -> Result<(), String>;
}

impl<F> PackageIndexResolver for F
where
    F: Fn(&PackageClosure, &StagingContract) -> Result<(), String>,
{
    fn resolve(&self, closure: &PackageClosure, contract: &StagingContract) -> Result<(), String> {
        self(closure, contract)
    }
}

pub trait UnitBinaryChecker {
    /// Layer 4: check actual compiled unit binary requirements.
    fn check_units(
        &self,
        evaluated: &EvaluatedGeneration,
        closure: &PackageClosure,
    ) -> Result<(), String>;
}

impl<F> UnitBinaryChecker for F
where
    F: Fn(&EvaluatedGeneration, &PackageClosure) -> Result<(), String>,
{
    fn check_units(
        &self,
        evaluated: &EvaluatedGeneration,
        closure: &PackageClosure,
    ) -> Result<(), String> {
        self(evaluated, closure)
    }
}

pub trait PreErasurePackageStager {
    /// Stage `pkgs.idx`, `pkgs-store/<blake3hex>` and `pkgs.verified` into the
    /// contract's stage directory before erasure begins.
    fn stage_packages(&self, contract: &StagingContract) -> Result<(), String>;
}

impl<F> PreErasurePackageStager for F
where
    F: Fn(&StagingContract) -> Result<(), String>,
{
    fn stage_packages(&self, contract: &StagingContract) -> Result<(), String> {
        self(contract)
    }
}

/// Default staging helper for host tests: writes an empty signed-index
/// placeholder and a marker for the closure packages with synthetic scores.
pub struct TestPackageStager;

impl PreErasurePackageStager for TestPackageStager {
    fn stage_packages(&self, contract: &StagingContract) -> Result<(), String> {
        fs::create_dir_all(&contract.store_dir)
            .map_err(|error| format!("mkdir {}: {error}", contract.store_dir.display()))?;
        fs::write(&contract.index_path, "R9PKG01\n").map_err(|error| {
            format!("write {}: {error}", contract.index_path.display())
        })?;
        let mut packages = Vec::new();
        for (index, name) in contract.closure.all_selected_names().into_iter().enumerate() {
            let score = format!("{:064x}", index + 1);
            let blob = contract.blob_path(&score);
            fs::write(&blob, format!("blob {name}\n"))
                .map_err(|error| format!("write {}: {error}", blob.display()))?;
            packages.push(VerifiedPackage::new(name, "test", score));
        }
        contract.write_verified_marker(&packages)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitBinaryRequirement {
    pub unit_id: &'static str,
    pub bin: &'static str,
    pub package: Option<&'static str>,
    pub reason: &'static str,
}

/// Mirror of `r9-rebuild`'s `compile_units` unit-generation
/// conditions, reconciled with the shared catalog.  Validation layer 4 checks
/// these bins are provided by the selected package closure.
pub fn generation_unit_requirements(spec: &NodeSpec) -> Vec<UnitBinaryRequirement> {
    let mut out: Vec<UnitBinaryRequirement> = Vec::new();
    let mut add = |unit_id: &'static str, bin: &'static str, reason: &'static str| {
        let package = pkgs::package_for_bin(bin).map(|record| record.name);
        out.push(UnitBinaryRequirement { unit_id, bin, package, reason });
    };
    if spec.authority.enable {
        add("domd", "/bin/domd", "mesh.authority.enable");
        add("exportfs.dom", "/bin/exportfs", "mesh.authority.enable");
        add("beacon.dom", "/bin/beacon", "mesh.authority.enable");
    }
    if spec.discover.enable {
        add("discover", "/bin/discover", "mesh.discover.enable");
    }
    if spec.services.venti.enable {
        add("venti", "/bin/ventisrv", "services.venti.enable");
        add("beacon.venti", "/bin/beacon", "services.venti.enable");
    }
    if spec.services.fossil.enable {
        add("fossil", "/bin/fossilsrv", "services.fossil.enable");
        add("beacon.fossil", "/bin/beacon", "services.fossil.enable");
    }
    if spec.services.cpu.enable {
        if !spec.authority.enable && !spec.services.fossil.enable {
            add("exportfs.cpu", "/bin/exportfs", "services.cpu.enable");
        }
        add("beacon.cpu", "/bin/beacon", "services.cpu.enable");
        if spec.services.cpu.migration_enable {
            add("migd", "/bin/migd", "services.cpu.migration.enable");
            add("beacon.mig", "/bin/beacon", "services.cpu.migration.enable");
        }
    }
    if spec.services.gpu.enable {
        add("beacon.gpu", "/bin/beacon", "services.gpu.enable");
        if spec.services.gpu.infer_daemon {
            add("r9-infer", "/bin/r9-infer", "services.gpu.inferDaemon.enable");
        }
    }
    if spec.services.desktop.enable {
        add("rio", "/bin/rio", "services.desktop.enable");
        if spec.services.desktop.export_remote_rio {
            add("beacon.rio", "/bin/beacon", "services.desktop.exportRemoteRio");
        }
    }
    if spec.services.desktop.plumber.enable {
        add("plumber", "/bin/plumber", "services.desktop.plumber.enable");
    }
    if spec.services.desktop.enable
        && spec.environment.system_packages.iter().any(|package| package == "cpusrv")
    {
        add("cpusrv", "/bin/cpusrv", "services.desktop.enable + cpusrv package");
    }
    if spec.services.desktop.bar.enable {
        add("bar", "/bin/bar", "services.desktop.bar.enable");
    }
    if spec.services.desktop.fbcons.enable {
        add("fbcons", "/bin/fbcons", "services.desktop.fbcons.enable");
    }
    if spec.services.audio.enable && spec.services.audio.export_sink {
        add("beacon.audio", "/bin/beacon", "services.audio.exportSink");
    }
    if spec.services.audio.mux.enable {
        add("audiomux", "/bin/audiomux", "services.audio.mux.enable");
    }
    if spec.services.webfs.enable {
        add("webfs", "/bin/webfs", "services.webfs.enable");
    }
    if spec.services.upas.enable {
        add("upas", "/bin/upas", "services.upas.enable");
        if spec.services.upas.imap.enable {
            add("upas-imap", "/bin/upas", "services.upas.imap.enable");
        }
    }
    if spec.services.chat.enable {
        add("chat-rs", "/bin/chat-rs", "services.chat.enable");
    }
    if spec.services.r9sl.enable {
        add("r9sl", "/bin/r9sl", "services.r9sl.enable");
    }
    if spec.services.roads.enable {
        add("roadssrv", "/bin/roadssrv", "services.roads.enable");
    }
    if spec.services.enrollsrv.enable {
        add("enrollsrv", "/bin/enrollsrv", "services.enrollsrv.enable");
    }
    if spec.services.crlsync.enable {
        add("crlsync", "/bin/crlsync", "services.crlsync.enable");
    }
    if spec.services.cc_agent == "always" {
        add("r9-cc", "/bin/r9-cc", "services.ccAgent.enable = always");
    }
    if spec.services.dmz.web_enable {
        add("dmz-web", "/bin/dmz-web", "services.dmz.web.enable");
    }
    if spec.services.dmz.enroll_enable {
        add("dmz-enroll", "/bin/dmz-enroll", "services.dmz.enroll.enable");
    }
    if spec.services.dmz.edge_enable {
        add("dmz-edge", "/bin/dmz-edge", "services.dmz.edge.enable");
    }
    if spec.auto_upgrade {
        add("r9-cfg-agent", "/bin/r9-rebuild", "system.autoUpgrade.enable");
    }
    if spec.programs.starship.enable && spec.programs.starship.mode == "daemon" {
        add("starship", "/bin/starship", "programs.starship.enable daemon");
    }
    out
}

pub fn validate_unit_requirements_against_closure(
    spec: &NodeSpec,
    closure: &PackageClosure,
) -> Result<(), String> {
    let mut errors = Vec::new();
    for requirement in generation_unit_requirements(spec) {
        match requirement.package {
            None => errors.push(format!(
                "unit '{}' binary '{}' is not provided by any catalog package ({})",
                requirement.unit_id, requirement.bin, requirement.reason
            )),
            Some(package) => {
                if !closure.contains_system(package) {
                    errors.push(format!(
                        "unit '{}' requires binary '{}' from package '{package}', which is not in the effective system closure ({})",
                        requirement.unit_id, requirement.bin, requirement.reason
                    ));
                }
            }
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

/// Built-in hook implementation for layer 4.
pub struct ClosureUnitBinaryChecker;

impl UnitBinaryChecker for ClosureUnitBinaryChecker {
    fn check_units(
        &self,
        evaluated: &EvaluatedGeneration,
        closure: &PackageClosure,
    ) -> Result<(), String> {
        validate_unit_requirements_against_closure(&evaluated.spec, closure)
    }
}

/// Check the catalog's own unit-binary metadata maps to real catalog packages.
pub fn catalog_unit_reconciliation_errors() -> Vec<String> {
    let mut errors = Vec::new();
    for record in pkgs::CONTRIBUTORS {
        for bin in record.unit_binaries {
            if let Some(package) = pkgs::package_for_bin(bin) {
                if !pkgs::has_package(package.name) {
                    errors.push(format!(
                        "contributor '{}' binary '{}' maps to missing package '{}'",
                        record.id, bin, package.name
                    ));
                }
            } else {
                errors.push(format!(
                    "contributor '{}' binary '{}' is not provided by any catalog package",
                    record.id, bin
                ));
            }
        }
        for package in record.required_packages {
            if !pkgs::has_package(package) {
                errors.push(format!(
                    "contributor '{}' requires unknown package '{package}'",
                    record.id
                ));
            }
        }
        for tree in record.required_source_trees {
            if !pkgs::has_package(tree) || !pkgs::allowed_in_layer(tree, "source") {
                errors.push(format!(
                    "contributor '{}' requires unknown source tree '{tree}'",
                    record.id
                ));
            }
        }
        for cond in record.conditional_source_trees {
            if !pkgs::has_package(cond.tree) || !pkgs::allowed_in_layer(cond.tree, "source") {
                errors.push(format!(
                    "contributor '{}' requires unknown conditional source tree '{}'",
                    record.id, cond.tree
                ));
            }
            if !pkgs::CONTRIBUTORS.iter().any(|candidate| candidate.id == cond.requires) {
                errors.push(format!(
                    "contributor '{}' conditional tree references unknown contributor '{}'",
                    record.id, cond.requires
                ));
            }
        }
    }
    errors
}

pub fn normalize_stage_arch(arch: &str) -> String {
    match arch {
        "amd64" => "x86_64".to_owned(),
        "arm64" => "aarch64".to_owned(),
        other => other.to_owned(),
    }
}

pub fn path_is_within(path: &Path, root: &Path) -> bool {
    path == root || path.starts_with(root)
}
