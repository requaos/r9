//! Build planning, rustc/rust-lld command emission, BLAKE3 fingerprint cache
//! and execution.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use crate::blake3::{self, Hasher};
use crate::features::resolve_features;
use crate::graph::{BuildUnit, Selection, UnitGraph, UnitId, build_unit_graph};
use crate::manifest::{
    ManifestError, Package, PackageId, Profile, TargetKind, Workspace, WorkspaceLoad,
};

#[derive(Debug, Clone)]
pub struct BuildOptions {
    pub manifest_path: Option<PathBuf>,
    pub target: Option<String>,
    pub sysroot: Option<PathBuf>,
    pub edition: Option<String>,
    pub cfgs: Vec<String>,
    pub features: Vec<String>,
    pub no_default_features: bool,
    pub vendor_dirs: Vec<PathBuf>,
    pub out_dir: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub profile: String,
    pub rustc: Option<String>,
    pub linker: Option<String>,
    pub linker_flavor: Option<String>,
    pub link_args: Vec<String>,
    pub link_script: Option<PathBuf>,
    pub relink: bool,
    pub dry_run: bool,
    pub force_response_file: bool,
    pub response_file_threshold: usize,
    pub packages: Vec<String>,
    pub bins: Vec<String>,
    pub lib_only: bool,
    pub verbose: bool,
}

impl Default for BuildOptions {
    fn default() -> Self {
        BuildOptions {
            manifest_path: None,
            target: None,
            sysroot: None,
            edition: None,
            cfgs: Vec::new(),
            features: Vec::new(),
            no_default_features: false,
            vendor_dirs: Vec::new(),
            out_dir: None,
            cache_dir: None,
            profile: "dev".to_string(),
            rustc: None,
            linker: None,
            linker_flavor: None,
            link_args: Vec::new(),
            link_script: None,
            relink: false,
            dry_run: false,
            force_response_file: false,
            response_file_threshold: 64,
            packages: Vec::new(),
            bins: Vec::new(),
            lib_only: false,
            verbose: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanRole {
    Primary,
    R9Library,
    R9ProcMacro,
}

#[derive(Debug, Clone)]
pub struct CommandPlan {
    pub unit: UnitId,
    pub role: PlanRole,
    pub program: String,
    pub args: Vec<String>,
    pub response_file: Option<PathBuf>,
    pub output: PathBuf,
    pub rustc_output: PathBuf,
    pub extra_outputs: Vec<PathBuf>,
    pub stdout_capture: Option<PathBuf>,
    pub archive_dir: Option<PathBuf>,
    pub linker: Option<String>,
}

impl CommandPlan {
    pub fn shell_line(&self) -> String {
        let mut out = shell_quote(&self.program);
        if let Some(rsp) = &self.response_file {
            out.push(' ');
            out.push('@');
            out.push_str(&shell_quote(&rsp.display().to_string()));
        } else {
            for arg in &self.args {
                out.push(' ');
                out.push_str(&shell_quote(arg));
            }
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct BuildReport {
    pub out_dir: PathBuf,
    pub profile_dir: PathBuf,
    pub compiled: Vec<String>,
    pub up_to_date: Vec<String>,
    pub binaries: Vec<PathBuf>,
    pub plan: Vec<CommandPlan>,
}

#[derive(Debug, Clone)]
pub struct BuildError(pub String);

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BuildError {}

fn fail<T>(message: impl Into<String>) -> Result<T, BuildError> {
    Err(BuildError(message.into()))
}

impl From<ManifestError> for BuildError {
    fn from(error: ManifestError) -> Self {
        BuildError(error.0)
    }
}

#[derive(Debug, Clone)]
struct ProfileSettings {
    opt_level: String,
    debug: Option<String>,
    panic: Option<String>,
    lto: Option<String>,
    strip: Option<String>,
    codegen_units: Option<u32>,
    overflow_checks: Option<bool>,
}

fn effective_profile(ws: &WorkspaceLoad, name: &str) -> Result<ProfileSettings, BuildError> {
    let default = match name {
        "dev" | "test" => Some(Profile { opt_level: Some("0".to_string()), ..Profile::default() }),
        "release" | "bench" => {
            Some(Profile { opt_level: Some("3".to_string()), ..Profile::default() })
        }
        _ => None,
    };
    let table = ws.workspace_manifest.profiles.get(name);
    let base = match (default, table) {
        (Some(base), _) => base,
        (None, Some(_)) => Profile::default(),
        (None, None) => {
            return fail(format!(
                "unknown profile `{name}`: expected dev, release or a [profile.<name>] in {}",
                ws.root_manifest_path.display()
            ));
        }
    };
    let mut profile = base;
    if let Some(overlay) = table {
        if overlay.opt_level.is_some() {
            profile.opt_level = overlay.opt_level.clone();
        }
        if overlay.debug.is_some() {
            profile.debug = overlay.debug.clone();
        }
        if overlay.panic.is_some() {
            profile.panic = overlay.panic.clone();
        }
        if overlay.lto.is_some() {
            profile.lto = overlay.lto.clone();
        }
        if overlay.strip.is_some() {
            profile.strip = overlay.strip.clone();
        }
        if overlay.codegen_units.is_some() {
            profile.codegen_units = overlay.codegen_units;
        }
        if overlay.overflow_checks.is_some() {
            profile.overflow_checks = overlay.overflow_checks;
        }
    }
    Ok(ProfileSettings {
        opt_level: profile.opt_level.unwrap_or_else(|| "0".to_string()),
        debug: profile.debug,
        panic: profile.panic,
        lto: profile.lto,
        strip: profile.strip,
        codegen_units: profile.codegen_units,
        overflow_checks: profile.overflow_checks,
    })
}

pub fn run(options: &BuildOptions) -> Result<BuildReport, BuildError> {
    let cwd = std::env::current_dir()
        .map_err(|e| BuildError(format!("cannot determine current directory: {e}")))?;
    let manifest_path = match &options.manifest_path {
        Some(path) => resolve_existing_file(path, &cwd, "manifest")?,
        None => resolve_existing_file(Path::new("Cargo.toml"), &cwd, "manifest")?,
    };
    let target_arg = match &options.target {
        Some(value) => Some(resolve_target_arg(value, &cwd)),
        None => None,
    };
    let sysroot = options
        .sysroot
        .clone()
        .or_else(|| env_path("R9_SYSROOT"))
        .map(|p| resolve_plain_path(&p, &cwd));
    let vendor_dirs: Vec<PathBuf> =
        options.vendor_dirs.iter().map(|p| resolve_path(p, &cwd)).collect();
    let ws = Workspace::load_for_target(&manifest_path, &vendor_dirs, target_arg.as_deref())?;
    let is_r9 = target_is_r9(target_arg.as_deref());

    let roots = select_roots(&ws, options, &manifest_path)?;
    if roots.is_empty() {
        return fail("no packages selected to build");
    }
    let cli_features = split_features(&options.features);
    let resolved_features =
        resolve_features(&ws, &roots, &cli_features, options.no_default_features)
            .map_err(BuildError)?;
    let bin_filter: Option<BTreeSet<String>> =
        if options.bins.is_empty() { None } else { Some(options.bins.iter().cloned().collect()) };
    let selection =
        Selection { packages: &roots, bin_filter: bin_filter.as_ref(), lib_only: options.lib_only };
    let graph = build_unit_graph(&ws, &resolved_features, &selection)
        .map_err(|e| BuildError(e.to_string()))?;
    let profile = effective_profile(&ws, &options.profile)?;

    let rustc = options
        .rustc
        .clone()
        .or_else(|| env_string("R9_RUSTC"))
        .or_else(|| env_string("RUSTC"))
        .unwrap_or_else(|| "rustc".to_string());
    let explicit_linker =
        options.linker.clone().or_else(|| env_string("R9_LLD")).or_else(|| env_string("R9_LINKER"));
    let linker =
        explicit_linker.or_else(|| if is_r9 { Some("rust-lld".to_string()) } else { None });
    let linker_flavor = options
        .linker_flavor
        .clone()
        .or_else(|| if is_r9 && linker.is_some() { Some("gnu-lld".to_string()) } else { None });
    let link_script = match &options.link_script {
        Some(path) => Some(resolve_existing_file(path, &cwd, "linker script")?),
        None => None,
    };

    let target_label = target_label(target_arg.as_deref());
    let default_out_dir = ws.root_dir.join("target").join(format!("r9-build-{target_label}"));
    let out_dir =
        options.out_dir.as_ref().map(|p| resolve_plain_path(p, &cwd)).unwrap_or(default_out_dir);
    let profile_dir = out_dir.join(&options.profile);
    let deps_dir = profile_dir.join("deps");
    let proc_macro_dir = profile_dir.join("proc-macro");
    let rsp_dir = profile_dir.join("rsp");
    let cache_dir = options
        .cache_dir
        .as_ref()
        .map(|p| resolve_plain_path(p, &cwd))
        .unwrap_or_else(|| out_dir.join("cache"));

    let outputs = compute_outputs(&graph, &deps_dir, &profile_dir, &proc_macro_dir, is_r9);
    let profile_flags = profile_flags(&profile);
    let linker_flags = linker_flags(
        linker.as_deref(),
        linker_flavor.as_deref(),
        is_r9,
        link_script.as_deref(),
        &options.link_args,
    );
    let plans = build_plans(
        &ws,
        &graph,
        &resolved_features,
        &outputs,
        &PlanConfig {
            rustc: &rustc,
            target: target_arg.as_deref(),
            sysroot: sysroot.as_deref(),
            edition: options.edition.as_deref(),
            cfgs: &options.cfgs,
            profile_flags: &profile_flags,
            linker_flags: &linker_flags,
            deps_dir: &deps_dir,
            is_r9,
            linker: linker.as_deref(),
            force_response_file: options.force_response_file,
            response_threshold: options.response_file_threshold,
            rsp_dir: &rsp_dir,
        },
    )?;

    if options.dry_run {
        print_plan(&ws, &plans, &out_dir, &cache_dir, target_arg.as_deref(), &options.profile);
        return Ok(BuildReport {
            out_dir,
            profile_dir,
            compiled: Vec::new(),
            up_to_date: Vec::new(),
            binaries: plans
                .iter()
                .filter(|p| graph.units[&p.unit].id.kind == TargetKind::Bin)
                .map(|p| p.output.clone())
                .collect(),
            plan: plans,
        });
    }

    fs::create_dir_all(&profile_dir)
        .map_err(|e| BuildError(format!("cannot create {}: {e}", profile_dir.display())))?;
    fs::create_dir_all(&deps_dir)
        .map_err(|e| BuildError(format!("cannot create {}: {e}", deps_dir.display())))?;
    fs::create_dir_all(&cache_dir)
        .map_err(|e| BuildError(format!("cannot create {}: {e}", cache_dir.display())))?;

    let mut records: BTreeMap<UnitId, UnitRecord> = BTreeMap::new();
    let mut compiled = Vec::new();
    let mut up_to_date = Vec::new();
    let mut binaries = Vec::new();

    let mut start = 0;
    while start < plans.len() {
        let unit_id = plans[start].unit.clone();
        let mut end = start + 1;
        while end < plans.len() && plans[end].unit == unit_id {
            end += 1;
        }
        let steps = &plans[start..end];
        let unit = &graph.units[&unit_id];
        let fingerprint = compute_fingerprint(
            &unit_id,
            steps,
            unit,
            &ws,
            &records,
            target_arg.as_deref(),
            sysroot.as_deref(),
        )?;
        let cache_path = cache_dir.join(format!("{}.fingerprint", unit_cache_key(&unit_id)));
        let forced = options.relink && unit_id.kind == TargetKind::Bin;
        if !forced {
            if let Some(record) = load_record(&cache_path) {
                if record.fingerprint == fingerprint && record_matches(&record, steps)? {
                    eprintln!("[r9-build] up-to-date {}", unit_id);
                    up_to_date.push(unit_id.to_string());
                    records.insert(unit_id.clone(), record);
                    start = end;
                    continue;
                }
            }
        }
        eprintln!("[r9-build] compile {}", unit_id);
        let mut output_records = Vec::new();
        for plan in steps {
            let actual_args = if let Some(rsp) = &plan.response_file {
                if let Some(parent) = rsp.parent() {
                    fs::create_dir_all(parent).map_err(|e| {
                        BuildError(format!("cannot create {}: {e}", parent.display()))
                    })?;
                }
                let mut text = String::new();
                for arg in &plan.args {
                    text.push_str(arg);
                    text.push('\n');
                }
                fs::write(rsp, text)
                    .map_err(|e| BuildError(format!("cannot write {}: {e}", rsp.display())))?;
                vec![format!("@{}", rsp.display())]
            } else {
                plan.args.clone()
            };
            if let Some(parent) = plan.output.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| BuildError(format!("cannot create {}: {e}", parent.display())))?;
            }
            if let Some(dir) = &plan.archive_dir {
                if dir.exists() {
                    fs::remove_dir_all(dir)
                        .map_err(|e| BuildError(format!("cannot clear {}: {e}", dir.display())))?;
                }
                fs::create_dir_all(dir)
                    .map_err(|e| BuildError(format!("cannot create {}: {e}", dir.display())))?;
            }
            if options.verbose {
                eprintln!("+ {}", plan.shell_line());
            }
            if let Some(capture) = &plan.stdout_capture {
                let work_dir = std::env::temp_dir();
                let output = Command::new(&plan.program)
                    .args(&actual_args)
                    .current_dir(&work_dir)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .output()
                    .map_err(|e| BuildError(format!("cannot run {}: {e}", plan.program)))?;
                if !output.status.success() {
                    let _ = std::io::stderr().write_all(&output.stderr);
                    return fail(format!(
                        "rustc failed for {} (exit {}): {}",
                        unit_id,
                        output.status.code().unwrap_or(1),
                        plan.shell_line()
                    ));
                }
                if let Some(parent) = capture.parent() {
                    fs::create_dir_all(parent).map_err(|e| {
                        BuildError(format!("cannot create {}: {e}", parent.display()))
                    })?;
                }
                if output.stdout.is_empty() {
                    return fail(format!(
                        "rustc succeeded for {} but wrote no metadata/capture output: {}",
                        unit_id,
                        plan.shell_line()
                    ));
                }
                fs::write(capture, &output.stdout)
                    .map_err(|e| BuildError(format!("cannot write {}: {e}", capture.display())))?;
                if !output.stderr.is_empty() {
                    let _ = std::io::stderr().write_all(&output.stderr);
                }
            } else {
                let status = Command::new(&plan.program)
                    .args(&actual_args)
                    .current_dir(&ws.root_dir)
                    .status()
                    .map_err(|e| BuildError(format!("cannot run {}: {e}", plan.program)))?;
                if !status.success() {
                    return fail(format!(
                        "rustc failed for {} (exit {}): {}",
                        unit_id,
                        status.code().unwrap_or(1),
                        plan.shell_line()
                    ));
                }
            }
            if let Some(dir) = &plan.archive_dir {
                let metadata_path = plan.stdout_capture.as_ref().ok_or_else(|| {
                    BuildError(format!("internal error: no metadata capture for {unit_id}"))
                })?;
                let metadata = fs::read(metadata_path).map_err(|e| {
                    BuildError(format!("cannot read {}: {e}", metadata_path.display()))
                })?;
                let mut objects: Vec<PathBuf> = Vec::new();
                let entries = fs::read_dir(dir)
                    .map_err(|e| BuildError(format!("cannot read {}: {e}", dir.display())))?;
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("o") {
                        objects.push(path);
                    }
                }
                objects.sort();
                if objects.is_empty() {
                    return fail(format!(
                        "rustc succeeded for {unit_id} but emitted no object files in {}",
                        dir.display()
                    ));
                }
                let mut members: Vec<(String, Vec<u8>)> = vec![("lib.rmeta".to_string(), metadata)];
                for (index, object) in objects.iter().enumerate() {
                    let bytes = fs::read(object).map_err(|e| {
                        BuildError(format!("cannot read {}: {e}", object.display()))
                    })?;
                    members.push((format!("obj{index}.o"), bytes));
                }
                let borrowed: Vec<(&str, &[u8])> =
                    members.iter().map(|(name, data)| (name.as_str(), data.as_slice())).collect();
                crate::archive::write_gnu_archive(&plan.output, &borrowed).map_err(|e| {
                    BuildError(format!("cannot write {}: {e}", plan.output.display()))
                })?;
            } else {
                if !plan.rustc_output.is_file() {
                    return fail(format!(
                        "rustc succeeded for {} but did not produce {}",
                        unit_id,
                        plan.rustc_output.display()
                    ));
                }
                if plan.rustc_output != plan.output {
                    if plan.output.exists() {
                        let _ = fs::remove_file(&plan.output);
                    }
                    fs::rename(&plan.rustc_output, &plan.output).map_err(|e| {
                        BuildError(format!(
                            "cannot move {} to {}: {e}",
                            plan.rustc_output.display(),
                            plan.output.display()
                        ))
                    })?;
                }
            }
            for (path, output) in plan_output_paths(plan)
                .into_iter()
                .zip(std::iter::once(&plan.output).chain(plan.extra_outputs.iter()))
            {
                if !path.is_file() {
                    return fail(format!(
                        "rustc succeeded for {} but did not produce {}",
                        unit_id,
                        path.display()
                    ));
                }
                let meta = fs::metadata(path)
                    .map_err(|e| BuildError(format!("stat {}: {e}", path.display())))?;
                let digest = blake3::to_hex(&hash_file(path)?);
                output_records.push(OutputRecord {
                    path: output.clone(),
                    blake3: digest,
                    size: meta.len(),
                });
            }
        }
        let record = UnitRecord { fingerprint, outputs: output_records };
        write_record(&cache_path, &unit_id, &record)?;
        records.insert(unit_id.clone(), record);
        compiled.push(unit_id.to_string());
        if unit_id.kind == TargetKind::Bin {
            if let Some(primary) = steps.first() {
                binaries.push(primary.output.clone());
            }
        }
        start = end;
    }

    Ok(BuildReport { out_dir, profile_dir, compiled, up_to_date, binaries, plan: plans })
}

fn select_roots(
    ws: &WorkspaceLoad,
    options: &BuildOptions,
    manifest_path: &Path,
) -> Result<Vec<PackageId>, BuildError> {
    if !options.packages.is_empty() {
        let mut roots = Vec::new();
        for name in &options.packages {
            let id = ws.members.get(name).ok_or_else(|| {
                let available: Vec<&str> = ws.members.keys().map(|s| s.as_str()).collect();
                BuildError(format!(
                    "package `{name}` is not a workspace member (available: {})",
                    available.join(", ")
                ))
            })?;
            if !roots.contains(id) {
                roots.push(id.clone());
            }
        }
        return Ok(roots);
    }
    if manifest_path != ws.root_manifest_path {
        if let Some(initial) = &ws.initial_package {
            return Ok(vec![initial.clone()]);
        }
    }
    Ok(ws.default_member_ids.clone())
}

fn compute_outputs(
    graph: &UnitGraph,
    deps_dir: &Path,
    profile_dir: &Path,
    proc_macro_dir: &Path,
    is_r9: bool,
) -> BTreeMap<UnitId, PathBuf> {
    let mut outputs = BTreeMap::new();
    for id in &graph.order {
        let unit = &graph.units[id];
        let path = match unit.id.kind {
            TargetKind::Lib => deps_dir.join(format!("lib{}.rlib", unit.target.crate_name)),
            TargetKind::ProcMacro => {
                if is_r9 {
                    proc_macro_dir.join(format!("lib{}.r9pm", unit.target.crate_name))
                } else {
                    deps_dir.join(host_dylib_name(&unit.target.crate_name))
                }
            }
            TargetKind::Bin => profile_dir.join(&unit.target.name),
        };
        outputs.insert(id.clone(), path);
    }
    outputs
}

fn host_dylib_name(crate_name: &str) -> String {
    let ext = if cfg!(target_os = "macos") {
        "dylib"
    } else if cfg!(target_os = "windows") {
        "dll"
    } else {
        "so"
    };
    if cfg!(target_os = "windows") {
        format!("{crate_name}.{ext}")
    } else {
        format!("lib{crate_name}.{ext}")
    }
}

struct PlanConfig<'a> {
    rustc: &'a str,
    target: Option<&'a str>,
    sysroot: Option<&'a Path>,
    edition: Option<&'a str>,
    cfgs: &'a [String],
    profile_flags: &'a [String],
    linker_flags: &'a [String],
    deps_dir: &'a Path,
    is_r9: bool,
    linker: Option<&'a str>,
    force_response_file: bool,
    response_threshold: usize,
    rsp_dir: &'a Path,
}

fn build_plans(
    ws: &WorkspaceLoad,
    graph: &UnitGraph,
    features: &crate::features::ResolvedFeatures,
    outputs: &BTreeMap<UnitId, PathBuf>,
    cfg: &PlanConfig<'_>,
) -> Result<Vec<CommandPlan>, BuildError> {
    let mut plans = Vec::new();
    for unit_id in &graph.order {
        let unit = &graph.units[unit_id];
        let pkg = &ws.packages[&unit.package_id];
        let output = outputs[unit_id].clone();
        let r9_proc_macro = cfg.is_r9 && unit.id.kind == TargetKind::ProcMacro;

        let mut externs: Vec<(String, PathBuf)> = Vec::new();
        for (key, dep) in &pkg.dependencies {
            if !features.dependency_active(&unit.package_id, key, dep.optional) {
                continue;
            }
            if let Some((extern_name, dep_unit)) = extern_for_dep(ws, &unit.package_id, key, dep) {
                let dep_path = outputs.get(&dep_unit).ok_or_else(|| {
                    BuildError(format!("internal error: no output path for dependency {dep_unit}"))
                })?;
                externs.push((extern_name, dep_path.clone()));
            }
        }
        if unit.id.kind == TargetKind::Bin {
            if let Some(lib) = pkg.lib_target() {
                if lib.kind == TargetKind::Lib {
                    let own_unit = UnitId {
                        package: unit.package_id.clone(),
                        kind: TargetKind::Lib,
                        name: lib.name.clone(),
                    };
                    if let Some(lib_path) = outputs.get(&own_unit) {
                        externs.push((lib.name.clone(), lib_path.clone()));
                    }
                }
            }
        }
        externs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let make_plan = |role: PlanRole,
                         crate_type: &str,
                         emit: &str,
                         link_step: bool,
                         out_dir: &Path,
                         output: PathBuf,
                         rustc_output: PathBuf,
                         rsp_suffix: &str|
         -> CommandPlan {
            let mut args: Vec<String> = Vec::new();
            args.push("--crate-name".to_string());
            args.push(unit.target.crate_name.clone());
            args.push("--edition".to_string());
            args.push(cfg.edition.map(str::to_string).unwrap_or_else(|| pkg.edition().to_string()));
            args.push("--crate-type".to_string());
            args.push(crate_type.to_string());
            args.push(format!("--emit={emit}"));
            if let Some(target) = cfg.target {
                args.push("--target".to_string());
                args.push(target.to_string());
            }
            if let Some(sysroot) = cfg.sysroot {
                args.push("--sysroot".to_string());
                args.push(sysroot.display().to_string());
            }
            for flag in cfg.profile_flags {
                if unit.id.kind == TargetKind::ProcMacro && flag.starts_with("-Cpanic=") {
                    continue;
                }
                args.push(flag.clone());
            }
            for cfg_value in cfg.cfgs {
                args.push("--cfg".to_string());
                args.push(cfg_value.clone());
            }
            for feature in &unit.features {
                args.push("--cfg".to_string());
                args.push(format!("feature=\"{feature}\""));
            }
            for (extern_name, dep_path) in &externs {
                args.push("--extern".to_string());
                args.push(format!("{extern_name}={}", dep_path.display()));
            }
            args.push("-L".to_string());
            args.push(format!("dependency={}", cfg.deps_dir.display()));
            if link_step {
                args.extend(cfg.linker_flags.iter().cloned());
            }
            if !pkg.is_workspace_member {
                args.push("--cap-lints".to_string());
                args.push("allow".to_string());
            }
            args.push("--out-dir".to_string());
            args.push(out_dir.display().to_string());
            args.push(unit.target.path.display().to_string());

            let rsp_name = format!(
                "{}-{}-{}-{}-{}.rsp",
                sanitize(&unit.package_id.name),
                sanitize(&unit.package_id.version),
                sanitize(rsp_suffix),
                unit.id.kind.label(),
                sanitize(&unit.target.crate_name)
            );
            let rsp_path = cfg.rsp_dir.join(rsp_name);
            let total_bytes: usize = args.iter().map(|a| a.len() + 1).sum();
            let use_rsp = cfg.force_response_file
                || args.len() >= cfg.response_threshold
                || total_bytes > 8192;
            let linker = if link_step {
                cfg.linker
                    .map(str::to_string)
                    .or_else(|| if cfg.is_r9 { Some("rust-lld".to_string()) } else { None })
            } else {
                None
            };
            CommandPlan {
                unit: unit_id.clone(),
                role,
                program: cfg.rustc.to_string(),
                args,
                response_file: if use_rsp { Some(rsp_path) } else { None },
                output,
                rustc_output,
                extra_outputs: Vec::new(),
                stdout_capture: None,
                archive_dir: None,
                linker,
            }
        };

        match (unit.id.kind, r9_proc_macro) {
            (TargetKind::Lib, _) if cfg.is_r9 => {
                let crate_name = &unit.target.crate_name;
                let obj_dir = cfg
                    .deps_dir
                    .parent()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| cfg.deps_dir.to_path_buf())
                    .join("obj")
                    .join(crate_name);
                let mut plan = make_plan(
                    PlanRole::R9Library,
                    "rlib",
                    "metadata=-,obj",
                    false,
                    &obj_dir,
                    output.clone(),
                    output,
                    "lib",
                );
                plan.stdout_capture = Some(obj_dir.join("lib.rmeta"));
                plan.archive_dir = Some(obj_dir);
                plans.push(plan);
            }
            (TargetKind::Lib, _) => {
                plans.push(make_plan(
                    PlanRole::Primary,
                    "rlib",
                    "dep-info,link",
                    false,
                    cfg.deps_dir,
                    output.clone(),
                    output,
                    "lib",
                ));
            }
            (TargetKind::ProcMacro, false) => {
                plans.push(make_plan(
                    PlanRole::Primary,
                    "proc-macro",
                    "dep-info,link",
                    true,
                    cfg.deps_dir,
                    output.clone(),
                    output,
                    "pm",
                ));
            }
            (TargetKind::ProcMacro, true) => {
                let crate_name = &unit.target.crate_name;
                let pm_dir = proc_macro_out_dir(&output);
                let r9pm = pm_dir.join(format!("lib{crate_name}.r9pm"));
                let rmeta = pm_dir.join(format!("lib{crate_name}.rmeta"));
                let mut plan = make_plan(
                    PlanRole::R9ProcMacro,
                    "proc-macro",
                    "dep-info,link",
                    true,
                    &pm_dir,
                    r9pm.clone(),
                    r9pm,
                    "pm",
                );
                plan.extra_outputs.push(rmeta);
                plans.push(plan);
            }
            (TargetKind::Bin, _) => {
                let dir = output.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
                let rustc_output = dir.join(&unit.target.crate_name);
                plans.push(make_plan(
                    PlanRole::Primary,
                    "bin",
                    "dep-info,link",
                    true,
                    &dir,
                    output,
                    rustc_output,
                    "bin",
                ));
            }
        }
    }
    Ok(plans)
}

fn extern_for_dep(
    ws: &WorkspaceLoad,
    package_id: &PackageId,
    key: &str,
    dep: &crate::manifest::ResolvedDependency,
) -> Option<(String, UnitId)> {
    let dep_pkg = ws.packages.get(&dep.package_id);
    let lib = match dep_pkg.and_then(Package::lib_target) {
        Some(lib) => lib,
        None => {
            return Some((
                normalize_extern(key),
                UnitId {
                    package: dep.package_id.clone(),
                    kind: TargetKind::Lib,
                    name: normalize_extern(key),
                },
            ));
        }
    };
    let extern_name = if dep.renamed { normalize_extern(key) } else { lib.name.clone() };
    let _ = package_id;
    Some((
        extern_name,
        UnitId { package: dep.package_id.clone(), kind: lib.kind, name: lib.name.clone() },
    ))
}

fn normalize_extern(name: &str) -> String {
    name.replace('-', "_")
}

fn proc_macro_out_dir(output: &Path) -> PathBuf {
    output.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn profile_flags(profile: &ProfileSettings) -> Vec<String> {
    let mut flags = vec![format!("-Copt-level={}", profile.opt_level)];
    if let Some(debug) = &profile.debug {
        flags.push(format!("-Cdebuginfo={debug}"));
    }
    if let Some(panic) = &profile.panic {
        flags.push(format!("-Cpanic={panic}"));
    }
    if let Some(lto) = &profile.lto {
        if lto != "off" && lto != "false" {
            flags.push(format!("-Clto={lto}"));
        }
    }
    if let Some(strip) = &profile.strip {
        flags.push(format!("-Cstrip={strip}"));
    }
    if let Some(units) = profile.codegen_units {
        flags.push(format!("-Ccodegen-units={units}"));
    }
    if let Some(overflow) = profile.overflow_checks {
        flags.push(format!("-Coverflow-checks={}", if overflow { "yes" } else { "no" }));
    }
    flags
}

fn linker_flags(
    linker: Option<&str>,
    flavor: Option<&str>,
    is_r9: bool,
    link_script: Option<&Path>,
    link_args: &[String],
) -> Vec<String> {
    let mut flags = Vec::new();
    if let Some(linker) = linker {
        flags.push(format!("-Clinker={linker}"));
    }
    if let Some(flavor) = flavor {
        if flavor.contains("lld") {
            flags.push("-Zunstable-options".to_string());
        }
        flags.push(format!("-Clinker-flavor={flavor}"));
    }
    if is_r9 {
        flags.push("-Clink-arg=-zmax-page-size=4096".to_string());
        flags.push("-Clink-arg=-znoexecstack".to_string());
    }
    if let Some(script) = link_script {
        flags.push(format!("-Clink-arg=-T{}", script.display()));
    }
    for arg in link_args {
        flags.push(format!("-Clink-arg={arg}"));
    }
    flags
}

fn print_plan(
    ws: &WorkspaceLoad,
    plans: &[CommandPlan],
    out_dir: &Path,
    cache_dir: &Path,
    target: Option<&str>,
    profile: &str,
) {
    println!("# r9-build plan (dry-run)");
    println!("# manifest: {}", ws.root_manifest_path.display());
    println!("# target: {}", target.unwrap_or("host"));
    println!("# profile: {profile}");
    println!("# out-dir: {}", out_dir.display());
    println!("# cache-dir: {}", cache_dir.display());
    let unit_count = {
        let mut count = 0;
        let mut index = 0;
        while index < plans.len() {
            count += 1;
            let unit = &plans[index].unit;
            index += 1;
            while index < plans.len() && &plans[index].unit == unit {
                index += 1;
            }
        }
        count
    };
    let mut index = 0;
    let mut unit_index = 0;
    while index < plans.len() {
        let unit = &plans[index].unit;
        let mut end = index + 1;
        while end < plans.len() && &plans[end].unit == unit {
            end += 1;
        }
        unit_index += 1;
        println!("[{unit_index}/{unit_count}] {unit}");
        for plan in &plans[index..end] {
            let role = match plan.role {
                PlanRole::Primary => None,
                PlanRole::R9Library => Some("r9 library metadata + objects -> archive"),
                PlanRole::R9ProcMacro => Some("r9 proc-macro static server + metadata"),
            };
            if let Some(role) = role {
                println!("#   step: {role}");
            }
            println!("#   output: {}", plan.output.display());
            for extra in &plan.extra_outputs {
                println!("#   sidecar: {}", extra.display());
            }
            if let Some(linker) = &plan.linker {
                println!("#   linker: {linker} -flavor gnu");
            }
            if let Some(rsp) = &plan.response_file {
                println!(
                    "+ {} @{}",
                    shell_quote(&plan.program),
                    shell_quote(&rsp.display().to_string())
                );
                println!("#   response file {} ({} args):", rsp.display(), plan.args.len());
                for arg in &plan.args {
                    println!("#     {arg}");
                }
            } else {
                println!("+ {}", plan.shell_line());
            }
        }
        index = end;
    }
}

fn shell_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=+@%,[]{}~".contains(c))
    {
        return arg.to_string();
    }
    format!("'{}'", arg.replace('\'', "'\\''"))
}

fn split_features(features: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in features {
        for part in entry.split(|c: char| c == ',' || c.is_whitespace()) {
            if !part.is_empty() && !out.iter().any(|existing| existing == part) {
                out.push(part.to_string());
            }
        }
    }
    out
}

fn target_is_r9(target: Option<&str>) -> bool {
    let Some(target) = target else {
        return false;
    };
    let lower = target.to_lowercase();
    if lower.contains("r9") {
        return true;
    }
    if Path::new(target).is_file() {
        if let Ok(text) = fs::read_to_string(target) {
            return text.to_lowercase().contains("\"r9\"");
        }
    }
    false
}

fn target_label(target: Option<&str>) -> String {
    let Some(target) = target else {
        return "host".to_string();
    };
    let raw = Path::new(target).file_stem().and_then(|s| s.to_str()).unwrap_or(target).to_string();
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    if out.is_empty() { "target".to_string() } else { out }
}

fn resolve_target_arg(value: &str, cwd: &Path) -> String {
    let path = Path::new(value);
    let candidate = if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) };
    if candidate.is_file() {
        fs::canonicalize(&candidate).unwrap_or(candidate).display().to_string()
    } else if value.ends_with(".json") || value.contains('/') || value.contains('\\') {
        normalize_path(&candidate).display().to_string()
    } else {
        value.to_string()
    }
}

fn resolve_existing_file(path: &Path, cwd: &Path, what: &str) -> Result<PathBuf, BuildError> {
    let resolved = resolve_path(path, cwd);
    if !resolved.is_file() {
        return fail(format!("{what} not found: {}", resolved.display()));
    }
    Ok(fs::canonicalize(&resolved).unwrap_or(resolved))
}

fn resolve_path(path: &Path, cwd: &Path) -> PathBuf {
    let resolved = resolve_plain_path(path, cwd);
    if resolved.exists() { fs::canonicalize(&resolved).unwrap_or(resolved) } else { resolved }
}

fn resolve_plain_path(path: &Path, cwd: &Path) -> PathBuf {
    if path.is_absolute() { normalize_path(path) } else { normalize_path(&cwd.join(path)) }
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

fn env_string(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn env_path(name: &str) -> Option<PathBuf> {
    env_string(name).map(PathBuf::from)
}

fn sanitize(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    out
}

fn unit_cache_key(id: &UnitId) -> String {
    let source_tag = blake3::to_hex(&blake3::hash(id.package.source.as_bytes()));
    let source_tag: String = source_tag.chars().take(8).collect();
    format!(
        "{}-{}-{}-{}-{}",
        sanitize(&id.package.name),
        sanitize(&id.package.version),
        id.kind.label(),
        sanitize(&id.name),
        source_tag
    )
}

#[derive(Debug, Clone)]
struct OutputRecord {
    path: PathBuf,
    blake3: String,
    size: u64,
}

#[derive(Debug, Clone)]
struct UnitRecord {
    fingerprint: String,
    outputs: Vec<OutputRecord>,
}

fn plan_output_paths(plan: &CommandPlan) -> Vec<&Path> {
    let mut paths = Vec::with_capacity(1 + plan.extra_outputs.len());
    paths.push(plan.output.as_path());
    paths.extend(plan.extra_outputs.iter().map(PathBuf::as_path));
    paths
}

fn record_matches(record: &UnitRecord, steps: &[CommandPlan]) -> Result<bool, BuildError> {
    let expected: Vec<&Path> = steps.iter().flat_map(|step| plan_output_paths(step)).collect();
    if record.outputs.len() != expected.len() {
        return Ok(false);
    }
    for (path, output) in expected.iter().zip(record.outputs.iter()) {
        if output.path != *path || !path.is_file() {
            return Ok(false);
        }
        let meta =
            fs::metadata(path).map_err(|e| BuildError(format!("stat {}: {e}", path.display())))?;
        if meta.len() != output.size {
            return Ok(false);
        }
        let digest = blake3::to_hex(&hash_file(path)?);
        if digest != output.blake3 {
            return Ok(false);
        }
    }
    Ok(true)
}

fn load_record(path: &Path) -> Option<UnitRecord> {
    let text = fs::read_to_string(path).ok()?;
    let mut fingerprint = None;
    let mut outputs: Vec<OutputRecord> = Vec::new();
    let mut pending_path: Option<PathBuf> = None;
    let mut pending_blake3: Option<String> = None;
    let mut pending_size: Option<u64> = None;
    for line in text.lines() {
        let (key, value) = line.split_once('=')?;
        match key {
            "fingerprint" => fingerprint = Some(value.to_string()),
            "output" => {
                if let (Some(path), Some(blake3), Some(size)) =
                    (pending_path.take(), pending_blake3.take(), pending_size.take())
                {
                    outputs.push(OutputRecord { path, blake3, size });
                }
                pending_path = Some(PathBuf::from(value));
            }
            "output_blake3" => pending_blake3 = Some(value.to_string()),
            "output_size" => pending_size = value.parse::<u64>().ok(),
            _ => {}
        }
    }
    if let (Some(path), Some(blake3), Some(size)) =
        (pending_path.take(), pending_blake3.take(), pending_size.take())
    {
        outputs.push(OutputRecord { path, blake3, size });
    }
    if outputs.is_empty() {
        return None;
    }
    Some(UnitRecord { fingerprint: fingerprint?, outputs })
}

fn write_record(path: &Path, unit: &UnitId, record: &UnitRecord) -> Result<(), BuildError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| BuildError(format!("cannot create {}: {e}", parent.display())))?;
    }
    let mut text = format!("version=2\nunit={}\nfingerprint={}\n", unit, record.fingerprint);
    for output in &record.outputs {
        text.push_str(&format!(
            "output={}\noutput_blake3={}\noutput_size={}\n",
            output.path.display(),
            output.blake3,
            output.size
        ));
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&tmp, text)
        .map_err(|e| BuildError(format!("cannot write {}: {e}", tmp.display())))?;
    fs::rename(&tmp, path).map_err(|e| BuildError(format!("cannot rename {}: {e}", path.display())))
}

fn compute_fingerprint(
    unit_id: &UnitId,
    steps: &[CommandPlan],
    unit: &BuildUnit,
    ws: &WorkspaceLoad,
    records: &BTreeMap<UnitId, UnitRecord>,
    target: Option<&str>,
    sysroot: Option<&Path>,
) -> Result<String, BuildError> {
    let pkg = &ws.packages[&unit.package_id];
    let mut hasher = Hasher::new();
    feed_str(&mut hasher, "r9-build-fingerprint-v2");
    feed_str(&mut hasher, &unit.id.to_string());
    feed_str(&mut hasher, target.unwrap_or("host"));
    if let Some(sysroot) = sysroot {
        feed_str(&mut hasher, &sysroot.display().to_string());
    }
    for plan in steps {
        feed_str(&mut hasher, "step");
        feed_str(&mut hasher, &plan.program);
        feed_str(&mut hasher, &plan.output.display().to_string());
        for extra in &plan.extra_outputs {
            feed_str(&mut hasher, &extra.display().to_string());
        }
        for arg in &plan.args {
            feed_str(&mut hasher, arg);
        }
    }
    feed_source_tree(&mut hasher, &pkg.dir)?;
    feed_file_meta(&mut hasher, "root-manifest", &ws.root_manifest_path)?;
    if let Some(target) = target {
        let path = Path::new(target);
        if path.is_file() {
            feed_file_meta(&mut hasher, "target-spec", path)?;
        }
    }
    if let Some(checksum) = &pkg.checksum_file {
        feed_file_meta(&mut hasher, "cargo-checksum", checksum)?;
    }
    let mut dep_ids: Vec<&UnitId> = unit.dependencies.iter().collect();
    dep_ids.sort();
    for dep in dep_ids {
        let record = records.get(dep).ok_or_else(|| {
            BuildError(format!(
                "internal error: dependency {dep} of {unit_id} has no fingerprint record"
            ))
        })?;
        feed_str(&mut hasher, "dep");
        feed_str(&mut hasher, &dep.to_string());
        feed_str(&mut hasher, &record.fingerprint);
        for output in &record.outputs {
            feed_str(&mut hasher, &output.path.display().to_string());
            feed_str(&mut hasher, &output.blake3);
            feed_u64(&mut hasher, output.size);
        }
    }
    Ok(hasher.finalize_hex())
}

fn feed_str(hasher: &mut Hasher, value: &str) {
    feed_bytes(hasher, value.as_bytes());
}

fn feed_bytes(hasher: &mut Hasher, value: &[u8]) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value);
}

fn feed_u64(hasher: &mut Hasher, value: u64) {
    hasher.update(&value.to_le_bytes());
}

fn feed_file_meta(hasher: &mut Hasher, tag: &str, path: &Path) -> Result<(), BuildError> {
    let meta =
        fs::metadata(path).map_err(|e| BuildError(format!("stat {}: {e}", path.display())))?;
    feed_str(hasher, tag);
    feed_str(hasher, &path.display().to_string());
    feed_u64(hasher, meta.len());
    let (secs, nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    feed_u64(hasher, secs);
    feed_u64(hasher, nanos as u64);
    let digest = hash_file(path)?;
    feed_bytes(hasher, &digest);
    Ok(())
}

fn feed_source_tree(hasher: &mut Hasher, root: &Path) -> Result<(), BuildError> {
    let mut files = Vec::new();
    collect_files(root, root, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    for (rel, path) in files {
        feed_file_meta(hasher, "source", &path)?;
        feed_str(hasher, &rel);
    }
    Ok(())
}

fn collect_files(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), BuildError> {
    let entries =
        fs::read_dir(dir).map_err(|e| BuildError(format!("cannot read {}: {e}", dir.display())))?;
    let mut items: Vec<_> = entries.flatten().collect();
    items.sort_by_key(|e| e.file_name());
    for entry in items {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" || name == "target" || name == "node_modules" {
            continue;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else { continue };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            collect_files(root, &path, out)?;
        } else if file_type.is_file() {
            let rel = path
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| path.to_string_lossy().into_owned());
            out.push((rel, path));
        }
    }
    Ok(())
}

fn hash_file(path: &Path) -> Result<[u8; 32], BuildError> {
    let mut file =
        File::open(path).map_err(|e| BuildError(format!("open {}: {e}", path.display())))?;
    let mut hasher = Hasher::new();
    let mut buf = [0u8; 65536];
    loop {
        let read =
            file.read(&mut buf).map_err(|e| BuildError(format!("read {}: {e}", path.display())))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hasher.finalize())
}
