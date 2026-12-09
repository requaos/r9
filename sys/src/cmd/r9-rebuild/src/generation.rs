#![forbid(unsafe_code)]

//! Deterministic generation and service-manifest compilation.
//!
//! Nothing here executes a binary, checks that a binary exists, or writes a
//! generation directory.  The compiler produces immutable in-memory bundles.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use r9_nixcfg::EvaluatedGeneration;
use r9_nixcfg::schema::{Arch, NodeSpec};

/// Safe ceiling strictly below Plan r9's 128-byte per-argument `exec` cap.
pub const MAX_SAFE_ARGV_LEN: usize = 96;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GenerationError {
    TooLongArgument { unit: String, field: &'static str, length: usize },
    EmptyUnitId,
    DuplicateUnitId(String),
    Manifest { line: usize, message: String },
    MissingManifestHeader,
    DuplicateManifestHeader,
    InvalidManifestVersion(u32),
    InvalidManifestField { record: &'static str, field: &'static str },
    UnknownManifestField { record: &'static str, field: String },
    InvalidHash { field: &'static str, value: String },
    UnknownGeneration(String),
    DuplicateGeneration(String),
    InsertFailed(String),
    PromotionFailed(String),
    NoPreviousGeneration,
    AlreadyCurrent(String),
    CannotPrune(String),
}

impl fmt::Display for GenerationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLongArgument { unit, field, length } => {
                write!(f, "unit '{unit}' {field} is {length} bytes; limit is {MAX_SAFE_ARGV_LEN}")
            }
            Self::EmptyUnitId => write!(f, "unit id is empty"),
            Self::DuplicateUnitId(id) => write!(f, "duplicate unit id '{id}'"),
            Self::Manifest { line, message } => write!(f, "manifest:{line}: {message}"),
            Self::MissingManifestHeader => write!(f, "manifest is missing its version header"),
            Self::DuplicateManifestHeader => write!(f, "manifest has more than one version header"),
            Self::InvalidManifestVersion(version) => {
                write!(f, "unsupported manifest version {version}")
            }
            Self::InvalidManifestField { record, field } => {
                write!(f, "manifest {record} is missing field '{field}'")
            }
            Self::UnknownManifestField { record, field } => {
                write!(f, "manifest {record} has unknown field '{field}'")
            }
            Self::InvalidHash { field, value } => {
                write!(f, "manifest field '{field}' is not a valid hex digest: {value}")
            }
            Self::UnknownGeneration(id) => write!(f, "unknown generation '{id}'"),
            Self::DuplicateGeneration(id) => write!(f, "generation '{id}' already exists"),
            Self::InsertFailed(message) => write!(f, "generation insertion failed: {message}"),
            Self::PromotionFailed(message) => {
                write!(f, "generation pointer promotion failed: {message}")
            }
            Self::NoPreviousGeneration => write!(f, "no previous generation is available"),
            Self::AlreadyCurrent(id) => write!(f, "generation '{id}' is already current"),
            Self::CannotPrune(message) => write!(f, "retention refused: {message}"),
        }
    }
}

impl std::error::Error for GenerationError {}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnitKind {
    Daemon,
    Beacon,
}

impl UnitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Daemon => "daemon",
            Self::Beacon => "beacon",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "daemon" => Some(Self::Daemon),
            "beacon" => Some(Self::Beacon),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitSpec {
    pub id: String,
    pub kind: UnitKind,
    pub unit_hash: String,
    pub bin: String,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledGeneration {
    pub gen_num: u32,
    pub gen_id: String,
    pub gen_dir: String,
    pub blake3_digest: String,
    pub units: Vec<UnitSpec>,
    pub service_files: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerationBundle {
    pub compiled: CompiledGeneration,
    pub manifest: String,
    pub evaluated_nix: String,
    pub spec: NodeSpec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub version: u32,
    pub gen_num: u32,
    pub sysname: String,
    pub domain: String,
    pub digest: String,
    pub units: Vec<UnitSpec>,
}

pub fn compile_generation(
    gen_num: u32,
    evaluated: &EvaluatedGeneration,
) -> Result<GenerationBundle, GenerationError> {
    let compiled = compile_units(gen_num, evaluated)?;
    let manifest = serialize_manifest(&compiled, &evaluated.spec);
    Ok(GenerationBundle {
        compiled,
        manifest,
        evaluated_nix: evaluated.frozen_nix.clone(),
        spec: evaluated.spec.clone(),
    })
}

pub fn compile_units(
    gen_num: u32,
    evaluated: &EvaluatedGeneration,
) -> Result<CompiledGeneration, GenerationError> {
    let spec = &evaluated.spec;
    let gen_id = format!("gen-{gen_num:04}");
    let gen_dir = format!("/cfg/r9/generations/{gen_id}");
    let svc_dir = format!("{gen_dir}/svc");

    let mut units = Vec::new();
    let mut service_files = BTreeMap::new();

    if spec.authority.enable {
        let dom_root = format!("/n/dom/{}", spec.domain);
        push_unit(
            &mut units,
            &gen_dir,
            "domd",
            UnitKind::Daemon,
            "/bin/domd",
            vec![
                "-d".to_owned(),
                spec.domain.clone(),
                "-k".to_owned(),
                spec.authority.active_signing_kid.to_string(),
            ],
            "",
        )?;
        push_unit(
            &mut units,
            &gen_dir,
            "exportfs.dom",
            UnitKind::Daemon,
            "/bin/exportfs",
            vec!["-a".to_owned(), "tcp!*!564".to_owned(), "-r".to_owned(), dom_root],
            "",
        )?;
        push_unit(
            &mut units,
            &gen_dir,
            "beacon.dom",
            UnitKind::Beacon,
            "/bin/beacon",
            vec!["-r".to_owned(), "dom:authority".to_owned(), "-p".to_owned(), "564".to_owned()],
            "",
        )?;
    }

    push_unit(
        &mut units,
        &gen_dir,
        "discover",
        UnitKind::Daemon,
        "/bin/discover",
        vec!["-d".to_owned(), spec.domain.clone()],
        "",
    )?;

    if spec.services.venti.enable {
        let mut config = String::new();
        config.push_str(&format!("compression {}\n", spec.services.venti.compression));
        for index in &spec.services.venti.index {
            config.push_str(&format!("isect {index}\n"));
        }
        for arena in &spec.services.venti.arenas {
            config.push_str(&format!("arenas {arena}\n"));
        }
        let config_path = format!("{svc_dir}/venti.cfg");
        service_files.insert("venti.cfg".to_owned(), config.clone());
        push_unit(
            &mut units,
            &gen_dir,
            "venti",
            UnitKind::Daemon,
            "/bin/venti/venti",
            vec![
                "-c".to_owned(),
                config_path,
                "-a".to_owned(),
                spec.services.venti.listen_addr.clone(),
            ],
            &config,
        )?;

        let storage_mask = resolve_group_mask(&spec.authority.groups, &["storage".to_owned()]);
        let tags = truncate_tag_csv(&spec.services.venti.beacon_tags, 48);
        push_unit(
            &mut units,
            &gen_dir,
            "beacon.venti",
            UnitKind::Beacon,
            "/bin/beacon",
            vec![
                "-r".to_owned(),
                "venti:main".to_owned(),
                "-p".to_owned(),
                extract_port(&spec.services.venti.listen_addr, "17034"),
                "-g".to_owned(),
                format!("0x{storage_mask:04x}"),
                "-t".to_owned(),
                tags,
            ],
            "",
        )?;
    }

    if spec.services.fossil.enable {
        let partition = spec.services.fossil.partition.as_deref().unwrap_or("/dev/sdC0/fossil");
        let config = format!(
            "fsys main config {partition}\n\
             fsys main venti {}\n\
             fsys main open\n\
             fsys main snaptime -s {}\n\
             srv -p fscons\n\
             listen {}\n",
            spec.services.fossil.venti_target,
            spec.services.fossil.snapshot_interval,
            spec.services.fossil.listen_addr
        );
        let config_path = format!("{svc_dir}/fossil.cfg");
        service_files.insert("fossil.cfg".to_owned(), config.clone());
        push_unit(
            &mut units,
            &gen_dir,
            "fossil",
            UnitKind::Daemon,
            "/bin/fossil/fossil",
            vec!["-c".to_owned(), config_path],
            &config,
        )?;
        push_unit(
            &mut units,
            &gen_dir,
            "beacon.fossil",
            UnitKind::Beacon,
            "/bin/beacon",
            vec![
                "-r".to_owned(),
                "fossil:main".to_owned(),
                "-p".to_owned(),
                extract_port(&spec.services.fossil.listen_addr, "564"),
                "-t".to_owned(),
                "qtleased,bulkpage".to_owned(),
            ],
            "",
        )?;
    }

    if spec.services.cpu.enable {
        let cpu_mask =
            resolve_group_mask(&spec.authority.groups, &spec.services.cpu.required_groups);
        if !spec.authority.enable && !spec.services.fossil.enable {
            push_unit(
                &mut units,
                &gen_dir,
                "exportfs.cpu",
                UnitKind::Daemon,
                "/bin/exportfs",
                vec![
                    "-a".to_owned(),
                    "tcp!*!564".to_owned(),
                    "-r".to_owned(),
                    spec.services.cpu.export_root.clone(),
                ],
                "",
            )?;
        }
        push_unit(
            &mut units,
            &gen_dir,
            "beacon.cpu",
            UnitKind::Beacon,
            "/bin/beacon",
            vec![
                "-r".to_owned(),
                "cpu:worker".to_owned(),
                "-p".to_owned(),
                "564".to_owned(),
                "-g".to_owned(),
                format!("0x{cpu_mask:04x}"),
            ],
            "",
        )?;
        if spec.services.cpu.migration_enable {
            let arch_tag = match spec.arch {
                Arch::X86_64 => "arch=x86_64",
                Arch::Aarch64 => "arch=aarch64",
            };
            push_unit(
                &mut units,
                &gen_dir,
                "migd",
                UnitKind::Daemon,
                "/bin/migd",
                vec!["-a".to_owned(), "tcp!*!17039".to_owned()],
                "",
            )?;
            push_unit(
                &mut units,
                &gen_dir,
                "beacon.mig",
                UnitKind::Beacon,
                "/bin/beacon",
                vec![
                    "-r".to_owned(),
                    "cpu:mig".to_owned(),
                    "-p".to_owned(),
                    "17039".to_owned(),
                    "-g".to_owned(),
                    format!("0x{cpu_mask:04x}"),
                    "-t".to_owned(),
                    arch_tag.to_owned(),
                ],
                "",
            )?;
        }
    }

    if spec.services.gpu.enable {
        let gpu_mask =
            resolve_group_mask(&spec.authority.groups, &spec.services.gpu.required_groups);
        let mode_tag = if spec.services.gpu.headless { "venus,headless" } else { "venus,shared" };
        push_unit(
            &mut units,
            &gen_dir,
            "beacon.gpu",
            UnitKind::Beacon,
            "/bin/beacon",
            vec![
                "-r".to_owned(),
                "gpu:compute".to_owned(),
                "-p".to_owned(),
                "564".to_owned(),
                "-g".to_owned(),
                format!("0x{gpu_mask:04x}"),
                "-t".to_owned(),
                mode_tag.to_owned(),
            ],
            "",
        )?;
        if spec.services.gpu.infer_daemon {
            push_unit(
                &mut units,
                &gen_dir,
                "r9-infer",
                UnitKind::Daemon,
                "/bin/r9-infer",
                vec!["--serve".to_owned(), "tcp!*!17042".to_owned()],
                "",
            )?;
        }
    }

    if spec.services.desktop.enable {
        let mut config = format!(
            "vdbar={}\nworkspaces={}\n",
            spec.services.desktop.vdbar_enable, spec.services.desktop.local_workspaces
        );
        for application in &spec.services.desktop.auto_launch {
            config.push_str(&format!("autolaunch={application}\n"));
        }
        let config_path = format!("{svc_dir}/desktop.cfg");
        service_files.insert("desktop.cfg".to_owned(), config.clone());
        push_unit(
            &mut units,
            &gen_dir,
            "rio",
            UnitKind::Daemon,
            "/bin/rio",
            vec!["-c".to_owned(), config_path],
            &config,
        )?;
        if spec.services.desktop.export_remote_rio {
            push_unit(
                &mut units,
                &gen_dir,
                "beacon.rio",
                UnitKind::Beacon,
                "/bin/beacon",
                vec![
                    "-r".to_owned(),
                    format!("rio:{}", spec.sysname),
                    "-p".to_owned(),
                    "564".to_owned(),
                ],
                "",
            )?;
        }
    }

    if spec.services.audio.enable && spec.services.audio.export_sink {
        push_unit(
            &mut units,
            &gen_dir,
            "beacon.audio",
            UnitKind::Beacon,
            "/bin/beacon",
            vec![
                "-r".to_owned(),
                format!("audio:{}", spec.services.audio.instance),
                "-p".to_owned(),
                "564".to_owned(),
            ],
            "",
        )?;
    }

    if spec.services.r9sl.enable {
        let config = format!(
            "vcpus={}\nmemory_mib={}\nseamless_wayland={}\n",
            spec.services.r9sl.vcpus,
            spec.services.r9sl.memory_mib,
            spec.services.r9sl.seamless_wayland
        );
        let config_path = format!("{svc_dir}/r9sl.cfg");
        service_files.insert("r9sl.cfg".to_owned(), config.clone());
        push_unit(
            &mut units,
            &gen_dir,
            "r9sl",
            UnitKind::Daemon,
            "/bin/r9sl",
            vec!["-f".to_owned(), config_path],
            &config,
        )?;
    }

    if spec.services.dmz.web_enable {
        let config = format!("domain {}\nlisten tcp!*!443\n", spec.domain);
        let config_path = format!("{svc_dir}/dmz-web.cfg");
        service_files.insert("dmz-web.cfg".to_owned(), config.clone());
        push_unit(
            &mut units,
            &gen_dir,
            "dmz-web",
            UnitKind::Daemon,
            "/bin/dmz-web",
            vec!["-c".to_owned(), config_path],
            &config,
        )?;
    }
    if spec.services.dmz.enroll_enable {
        let config = format!(
            "domain {}\ngroups {}\n",
            spec.domain,
            spec.authority.attenuated_groups.join(",")
        );
        let config_path = format!("{svc_dir}/dmz-enroll.cfg");
        service_files.insert("dmz-enroll.cfg".to_owned(), config.clone());
        push_unit(
            &mut units,
            &gen_dir,
            "dmz-enroll",
            UnitKind::Daemon,
            "/bin/dmz-enroll",
            vec!["-c".to_owned(), config_path],
            &config,
        )?;
    }
    if spec.services.dmz.edge_enable {
        let config = format!("domain {}\n", spec.domain);
        let config_path = format!("{svc_dir}/dmz-edge.cfg");
        service_files.insert("dmz-edge.cfg".to_owned(), config.clone());
        push_unit(
            &mut units,
            &gen_dir,
            "dmz-edge",
            UnitKind::Daemon,
            "/bin/dmz-edge",
            vec!["-c".to_owned(), config_path],
            &config,
        )?;
    }

    if spec.auto_upgrade {
        let remote_nix = format!("/n/dom/{}/nodes/{}.nix", spec.domain, spec.sysname);
        push_unit(
            &mut units,
            &gen_dir,
            "r9-cfg-agent",
            UnitKind::Daemon,
            "/bin/r9-rebuild",
            vec!["agent".to_owned(), "--watch".to_owned(), remote_nix],
            "",
        )?;
    }

    units.sort_by(|left, right| left.id.cmp(&right.id));
    validate_unit_ids(&units)?;
    Ok(CompiledGeneration {
        gen_num,
        gen_id,
        gen_dir,
        blake3_digest: evaluated.generation_blake3.clone(),
        units,
        service_files,
    })
}

/// Rejects empty or duplicate unit IDs.  `compile_units` checks this again
/// after its deterministic sort so the invariant is explicit at the bundle
/// boundary.
pub fn validate_unit_ids(units: &[UnitSpec]) -> Result<(), GenerationError> {
    let mut ids = BTreeSet::new();
    for unit in units {
        if unit.id.is_empty() {
            return Err(GenerationError::EmptyUnitId);
        }
        if !ids.insert(unit.id.clone()) {
            return Err(GenerationError::DuplicateUnitId(unit.id.clone()));
        }
    }
    Ok(())
}

fn push_unit(
    units: &mut Vec<UnitSpec>,
    gen_dir: &str,
    id: &str,
    kind: UnitKind,
    bin: &str,
    args: Vec<String>,
    cfg_payload: &str,
) -> Result<(), GenerationError> {
    if id.is_empty() {
        return Err(GenerationError::EmptyUnitId);
    }
    if units.iter().any(|unit| unit.id == id) {
        return Err(GenerationError::DuplicateUnitId(id.to_owned()));
    }
    if bin.len() > MAX_SAFE_ARGV_LEN {
        return Err(GenerationError::TooLongArgument {
            unit: id.to_owned(),
            field: "binary",
            length: bin.len(),
        });
    }
    for arg in &args {
        if arg.len() > MAX_SAFE_ARGV_LEN {
            return Err(GenerationError::TooLongArgument {
                unit: id.to_owned(),
                field: "argument",
                length: arg.len(),
            });
        }
    }

    let mut hasher = blake3::Hasher::new();
    hasher.update(bin.as_bytes());
    hasher.update(&[0]);
    for arg in &args {
        let normalized = normalize_generation_path(arg, gen_dir);
        hasher.update(normalized.as_bytes());
        hasher.update(&[0]);
    }
    hasher.update(cfg_payload.as_bytes());
    let full = hasher.finalize().to_hex().to_string();
    units.push(UnitSpec {
        id: id.to_owned(),
        kind,
        unit_hash: full[..32].to_owned(),
        bin: bin.to_owned(),
        args,
    });
    Ok(())
}

fn normalize_generation_path(arg: &str, gen_dir: &str) -> String {
    let masked = arg.replace(gen_dir, "<generation>");
    if let Some(index) = masked.find("/generations/gen-") {
        let prefix = &masked[..index + "/generations/gen-".len()];
        let rest = &masked[index + "/generations/gen-".len()..];
        if rest.len() >= 4 && rest.as_bytes()[0..4].iter().all(|b| b.is_ascii_digit()) {
            return format!("{prefix}XXXX{}", &rest[4..]);
        }
    }
    masked
}

pub fn serialize_manifest(compiled: &CompiledGeneration, spec: &NodeSpec) -> String {
    let mut out = format!(
        "# version=1 gen={} sysname={} domain={} digest={}\n",
        compiled.gen_num,
        escape_field(&spec.sysname),
        escape_field(&spec.domain),
        escape_field(&compiled.blake3_digest),
    );
    for unit in &compiled.units {
        let args = unit.args.iter().map(|arg| escape_field(arg)).collect::<Vec<_>>().join("|");
        out.push_str(&format!(
            "UNIT id={} kind={} hash={} bin={} args={}\n",
            escape_field(&unit.id),
            unit.kind.as_str(),
            escape_field(&unit.unit_hash),
            escape_field(&unit.bin),
            args,
        ));
    }
    out
}

pub fn parse_manifest(text: &str) -> Result<Manifest, GenerationError> {
    let mut header: Option<ManifestHeader> = None;
    let mut units = Vec::new();
    let mut ids = BTreeSet::new();

    for (line_number, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("# ") {
            if rest.starts_with("version=") {
                if header.is_some() {
                    return Err(GenerationError::DuplicateManifestHeader);
                }
                if !units.is_empty() {
                    return Err(GenerationError::Manifest {
                        line: line_number + 1,
                        message: "version header must precede UNIT records".to_owned(),
                    });
                }
                header = Some(parse_manifest_header(rest, line_number + 1)?);
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix("UNIT ") else {
            return Err(GenerationError::Manifest {
                line: line_number + 1,
                message: "expected a UNIT record or a comment".to_owned(),
            });
        };
        if header.is_none() {
            return Err(GenerationError::MissingManifestHeader);
        }
        let unit = parse_unit(rest, line_number + 1)?;
        if !ids.insert(unit.id.clone()) {
            return Err(GenerationError::Manifest {
                line: line_number + 1,
                message: format!("duplicate unit id '{}'", unit.id),
            });
        }
        units.push(unit);
    }

    let header = header.ok_or(GenerationError::MissingManifestHeader)?;
    Ok(Manifest {
        version: header.version,
        gen_num: header.gen_num,
        sysname: header.sysname,
        domain: header.domain,
        digest: header.digest,
        units,
    })
}

struct ManifestHeader {
    version: u32,
    gen_num: u32,
    sysname: String,
    domain: String,
    digest: String,
}

fn parse_manifest_header(rest: &str, line: usize) -> Result<ManifestHeader, GenerationError> {
    let fields = parse_fields(rest, line, "version header")?;
    expect_exact_fields(
        &fields,
        &["version", "gen", "sysname", "domain", "digest"],
        "version header",
    )?;
    let version = parse_u32(&fields, "version", line)?;
    if version != 1 {
        return Err(GenerationError::InvalidManifestVersion(version));
    }
    let gen_num = parse_u32(&fields, "gen", line)?;
    let sysname = fields.get("sysname").unwrap().clone();
    let domain = fields.get("domain").unwrap().clone();
    let digest = fields.get("digest").unwrap().clone();
    validate_hex("digest", &digest, 64)?;
    Ok(ManifestHeader { version, gen_num, sysname, domain, digest })
}

fn parse_unit(rest: &str, line: usize) -> Result<UnitSpec, GenerationError> {
    let fields = parse_fields(rest, line, "UNIT")?;
    expect_exact_fields(&fields, &["id", "kind", "hash", "bin", "args"], "UNIT")?;
    let id = fields.get("id").unwrap().clone();
    if id.is_empty() {
        return Err(GenerationError::EmptyUnitId);
    }
    let kind = UnitKind::parse(fields.get("kind").unwrap()).ok_or_else(|| {
        GenerationError::Manifest { line, message: "unknown unit kind".to_owned() }
    })?;
    let hash = fields.get("hash").unwrap().clone();
    validate_hex("hash", &hash, 32)?;
    let bin = fields.get("bin").unwrap().clone();
    let args = match fields.get("args").unwrap().as_str() {
        "" => Vec::new(),
        raw => raw
            .split('|')
            .map(unescape_field)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|message| GenerationError::Manifest { line, message })?,
    };
    Ok(UnitSpec { id, kind, unit_hash: hash, bin, args })
}

fn parse_fields(
    rest: &str,
    line: usize,
    record: &'static str,
) -> Result<BTreeMap<String, String>, GenerationError> {
    let mut fields = BTreeMap::new();
    for token in rest.split_whitespace() {
        let Some((key, value)) = token.split_once('=') else {
            return Err(GenerationError::Manifest {
                line,
                message: format!("record token '{token}' is not key=value"),
            });
        };
        if fields.contains_key(key) {
            return Err(GenerationError::Manifest {
                line,
                message: format!("duplicate field '{key}'"),
            });
        }
        if !matches!(
            key,
            "version"
                | "gen"
                | "sysname"
                | "domain"
                | "digest"
                | "id"
                | "kind"
                | "hash"
                | "bin"
                | "args"
        ) {
            return Err(GenerationError::UnknownManifestField { record, field: key.to_owned() });
        }
        let unescaped = if key == "args" {
            value.to_owned()
        } else {
            unescape_field(value).map_err(|message| GenerationError::Manifest { line, message })?
        };
        fields.insert(key.to_owned(), unescaped);
    }
    Ok(fields)
}

fn expect_exact_fields(
    fields: &BTreeMap<String, String>,
    expected: &[&'static str],
    record: &'static str,
) -> Result<(), GenerationError> {
    for &field in expected {
        if !fields.contains_key(field) {
            return Err(GenerationError::InvalidManifestField { record, field });
        }
    }
    if fields.len() != expected.len() {
        let unknown = fields
            .keys()
            .find(|field| !expected.contains(&field.as_str()))
            .cloned()
            .unwrap_or_default();
        return Err(GenerationError::UnknownManifestField { record, field: unknown });
    }
    Ok(())
}

fn parse_u32(
    fields: &BTreeMap<String, String>,
    field: &'static str,
    line: usize,
) -> Result<u32, GenerationError> {
    let value = fields.get(field).cloned().unwrap_or_default();
    value.parse::<u32>().map_err(|_| GenerationError::Manifest {
        line,
        message: format!("field '{field}' is not a u32: {value}"),
    })
}

fn validate_hex(field: &'static str, value: &str, length: usize) -> Result<(), GenerationError> {
    if value.len() != length || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(GenerationError::InvalidHash { field, value: value.to_owned() });
    }
    Ok(())
}

fn escape_field(value: &str) -> String {
    if value.is_empty() {
        return "\\0".to_owned();
    }
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ' ' => out.push_str("\\s"),
            '=' => out.push_str("\\e"),
            '|' => out.push_str("\\p"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '#' => out.push_str("\\h"),
            other => out.push(other),
        }
    }
    out
}

fn unescape_field(value: &str) -> Result<String, String> {
    if value == "\\0" {
        return Ok(String::new());
    }
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let Some(escaped) = chars.next() else {
            return Err("trailing backslash in escaped field".to_owned());
        };
        match escaped {
            '\\' => out.push('\\'),
            's' => out.push(' '),
            'e' => out.push('='),
            'p' => out.push('|'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'h' => out.push('#'),
            '0' => return Err("empty sentinel must stand alone".to_owned()),
            other => return Err(format!("unknown escape '\\{other}'")),
        }
    }
    Ok(out)
}

fn resolve_group_mask(registry: &BTreeMap<String, u8>, names: &[String]) -> u64 {
    let mut mask = 0u64;
    for name in names {
        if let Some(bit) = registry.get(name)
            && *bit < 64
        {
            mask |= 1u64 << bit;
        }
    }
    if mask == 0 { 0x0001 } else { mask }
}

fn extract_port(address: &str, fallback: &str) -> String {
    address
        .rsplit('!')
        .next()
        .filter(|port| !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()))
        .unwrap_or(fallback)
        .to_owned()
}

fn truncate_tag_csv(tags: &[String], max_bytes: usize) -> String {
    let mut out = String::new();
    for tag in tags {
        let separator = if out.is_empty() { "" } else { "," };
        if out.len() + separator.len() + tag.len() > max_bytes {
            break;
        }
        out.push_str(separator);
        out.push_str(tag);
    }
    if out.is_empty() { "r9".to_owned() } else { out }
}

/// In-memory generation store with explicit current/previous pointers.
pub trait GenerationStore {
    fn insert_bundle(&mut self, bundle: GenerationBundle) -> Result<(), GenerationError>;
    fn promote(&mut self, gen_id: &str) -> Result<(), GenerationError>;
    fn get(&self, gen_id: &str) -> Option<&GenerationBundle>;
    fn current_generation(&self) -> Option<&str>;
    fn previous_generation(&self) -> Option<&str>;
    fn generation_ids(&self) -> Vec<String>;
    fn prune(&mut self, retention: usize) -> Result<Vec<String>, GenerationError>;
}

#[derive(Clone, Debug)]
pub struct MemoryGenerationStore {
    bundles: BTreeMap<String, GenerationBundle>,
    current: Option<String>,
    previous: Option<String>,
    fail_next_insert: bool,
    fail_next_promotion: bool,
}

impl Default for MemoryGenerationStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryGenerationStore {
    pub fn new() -> Self {
        Self {
            bundles: BTreeMap::new(),
            current: None,
            previous: None,
            fail_next_insert: false,
            fail_next_promotion: false,
        }
    }

    pub fn inject_insert_failure(&mut self) {
        self.fail_next_insert = true;
    }

    pub fn inject_promotion_failure(&mut self) {
        self.fail_next_promotion = true;
    }
}

impl GenerationStore for MemoryGenerationStore {
    fn insert_bundle(&mut self, bundle: GenerationBundle) -> Result<(), GenerationError> {
        if self.fail_next_insert {
            self.fail_next_insert = false;
            return Err(GenerationError::InsertFailed("injected insertion failure".to_owned()));
        }
        let id = bundle.compiled.gen_id.clone();
        if self.bundles.contains_key(&id) {
            return Err(GenerationError::DuplicateGeneration(id));
        }
        self.bundles.insert(id, bundle);
        Ok(())
    }

    fn promote(&mut self, gen_id: &str) -> Result<(), GenerationError> {
        if self.fail_next_promotion {
            self.fail_next_promotion = false;
            return Err(GenerationError::PromotionFailed(
                "injected pointer-promotion failure".to_owned(),
            ));
        }
        if !self.bundles.contains_key(gen_id) {
            return Err(GenerationError::UnknownGeneration(gen_id.to_owned()));
        }
        self.previous = self.current.clone();
        self.current = Some(gen_id.to_owned());
        Ok(())
    }

    fn get(&self, gen_id: &str) -> Option<&GenerationBundle> {
        self.bundles.get(gen_id)
    }

    fn current_generation(&self) -> Option<&str> {
        self.current.as_deref()
    }

    fn previous_generation(&self) -> Option<&str> {
        self.previous.as_deref()
    }

    fn generation_ids(&self) -> Vec<String> {
        self.bundles.keys().cloned().collect()
    }

    fn prune(&mut self, retention: usize) -> Result<Vec<String>, GenerationError> {
        let keep = retention.max(1);
        let current = self.current.clone();
        let previous = self.previous.clone();
        let mut ids: Vec<String> = self.bundles.keys().cloned().collect();
        ids.sort_by_key(|id| std::cmp::Reverse(gen_number(id).unwrap_or(0)));
        let mut kept: BTreeSet<String> = ids.iter().take(keep).cloned().collect();
        if let Some(id) = current {
            kept.insert(id);
        }
        if let Some(id) = previous {
            kept.insert(id);
        }
        let mut removed = Vec::new();
        for id in ids {
            if !kept.contains(&id) {
                self.bundles.remove(&id);
                removed.push(id);
            }
        }
        Ok(removed)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitReport {
    pub gen_id: String,
    pub previous: Option<String>,
    pub removed: Vec<String>,
}

/// Inserts, promotes, then prunes.  A promotion failure leaves the newly
/// inserted bundle present but the old current/previous pointers active.
pub fn commit_generation(
    store: &mut dyn GenerationStore,
    bundle: GenerationBundle,
    retention: usize,
) -> Result<CommitReport, GenerationError> {
    let gen_id = bundle.compiled.gen_id.clone();
    store.insert_bundle(bundle)?;
    store.promote(&gen_id)?;
    let previous = store.previous_generation().map(ToOwned::to_owned);
    let removed = store.prune(retention)?;
    Ok(CommitReport { gen_id, previous, removed })
}

/// Explicit rollback-target validation.  `None` means the tracked previous
/// generation; a named target must still exist.
pub fn resolve_rollback_target(
    store: &dyn GenerationStore,
    explicit: Option<&str>,
) -> Result<String, GenerationError> {
    let target = match explicit {
        Some(id) => id.to_owned(),
        None => {
            store.previous_generation().ok_or(GenerationError::NoPreviousGeneration)?.to_owned()
        }
    };
    if store.get(&target).is_none() {
        return Err(GenerationError::UnknownGeneration(target));
    }
    if store.current_generation() == Some(target.as_str()) {
        return Err(GenerationError::AlreadyCurrent(target));
    }
    Ok(target)
}

fn gen_number(gen_id: &str) -> Option<u32> {
    gen_id.strip_prefix("gen-")?.parse().ok()
}

/// Synthesizes the host-model `plan9.ini` stanza set.  The bootloader does
/// not consume this yet; this function is a deterministic projection only.
pub fn synthesize_plan9_ini(
    store: &dyn GenerationStore,
    default_gen: &str,
    max_generations: usize,
) -> Result<String, GenerationError> {
    if store.get(default_gen).is_none() {
        return Err(GenerationError::UnknownGeneration(default_gen.to_owned()));
    }
    let mut ids = store.generation_ids();
    ids.sort_by_key(|id| std::cmp::Reverse(gen_number(id).unwrap_or(0)));
    let keep = max_generations.max(1);
    let mut selected: Vec<String> = ids.into_iter().take(keep).collect();
    if !selected.iter().any(|id| id == default_gen) {
        selected.push(default_gen.to_owned());
    }
    selected.sort_by_key(|id| std::cmp::Reverse(gen_number(id).unwrap_or(0)));

    let mut ini = String::from(
        "# r9-rebuild plan9.ini projection (host model; bootloader wiring deferred)\n[menu]\n",
    );
    for id in &selected {
        let bundle = store.get(id).ok_or_else(|| GenerationError::UnknownGeneration(id.clone()))?;
        let number = bundle.compiled.gen_num;
        ini.push_str(&format!(
            "menuitem=gen{number:04}, Plan r9 Generation {number:04} ({})\n",
            bundle.spec.sysname
        ));
    }
    let default_bundle = store
        .get(default_gen)
        .ok_or_else(|| GenerationError::UnknownGeneration(default_gen.to_owned()))?;
    ini.push_str(&format!("menudefault=gen{:04},3\n\n", default_bundle.compiled.gen_num));

    for id in &selected {
        let bundle = store.get(id).ok_or_else(|| GenerationError::UnknownGeneration(id.clone()))?;
        let spec = &bundle.spec;
        let number = bundle.compiled.gen_num;
        let kernel = match spec.arch {
            Arch::X86_64 => "9pc64",
            Arch::Aarch64 => "9virt64",
        };
        ini.push_str(&format!("[gen{number:04}]\n"));
        ini.push_str(&format!("bootfile={kernel}\n"));
        ini.push_str(&format!("sysname={}\n", spec.sysname));
        ini.push_str(&format!("r9.generation={}\n", bundle.compiled.gen_id));
        ini.push_str(&format!("r9.nvram={}\n", spec.nvram_partition));
        if let Some(rootfs) = &spec.rootfs_score {
            ini.push_str(&format!("r9.rootfs={rootfs}\n"));
        }
        for param in &spec.kernel_params {
            ini.push_str(&format!("{param}\n"));
        }
        ini.push('\n');
    }
    Ok(ini)
}
