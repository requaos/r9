#![forbid(unsafe_code)]

//! Deterministic generation and service-manifest compilation.
//!
//! The compiler produces immutable in-memory bundles; [`GenerationRoot`]
//! writes one under a staging name and renames it into place, so a reader
//! never observes a partial `gen-NNNN` directory.  Nothing here executes a
//! unit or checks that its binary exists.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crypto::mac::Blake3;
use r9_desktop_config::{CodecError, DesktopFile, LaunchMeta, encode};
use r9_nixcfg::EvaluatedGeneration;
use r9_nixcfg::schema::{
    Arch, Ipv4Config, NodeSpec, RcSpec, StarshipEntrySpec, StarshipEntryValue, StarshipSpec,
    UnlockPolicy,
};
use r9_pkgstore::{
    PkgIndex, ResolvedGenerationPackages, SourceTree, TreeKind, decode_hex32,
    resolve_generation_packages, source_tree_guest_path,
};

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
    Io(String),
    DesktopConfig(CodecError),
    PackageStore(String),
    HooksManifest { line: usize, message: String },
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
            Self::Io(message) => write!(f, "generation I/O error: {message}"),
            Self::DesktopConfig(error) => write!(f, "desktop.cfg: {error}"),
            Self::PackageStore(message) => write!(f, "package store: {message}"),
            Self::HooksManifest { line, message } => {
                write!(f, "hooks.manifest:{line}: {message}")
            }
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
    pub package_count: usize,
    pub initrd_digest: Option<String>,
    pub initrd_rebuild_required: bool,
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
    pub arch: Arch,
    pub nvram: String,
    pub rootfs: Option<String>,
    pub kernel_params: Vec<String>,
    pub unlock_policy: UnlockPolicy,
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
    compile_units_with_packages(gen_num, evaluated, None)
}

pub fn compile_units_with_packages(
    gen_num: u32,
    evaluated: &EvaluatedGeneration,
    packages: Option<&ResolvedGenerationPackages>,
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

    if spec.discover.enable {
        push_unit(
            &mut units,
            &gen_dir,
            "discover",
            UnitKind::Daemon,
            "/bin/discover",
            vec![
                "-d".to_owned(),
                spec.domain.clone(),
                "--unhealthy-after".to_owned(),
                spec.discover.unhealthy_after_sec.to_string(),
                "--dead-after".to_owned(),
                spec.discover.dead_after_sec.to_string(),
            ],
            "",
        )?;
    }

    if spec.services.venti.enable {
        let mut config = String::new();
        config.push_str(&format!("compression {}\n", spec.services.venti.compression));
        for index in &spec.services.venti.index {
            config.push_str(&format!("isect {index}\n"));
        }
        for arena in &spec.services.venti.arenas {
            config.push_str(&format!("arenas {arena}\n"));
        }
        service_files.insert("venti.cfg".to_owned(), config.clone());
        let arena = spec.services.venti.arenas.first().cloned().unwrap_or_default();
        let mut args = vec!["--dev".to_owned(), arena];
        if let Some(index) = spec.services.venti.index.first() {
            args.push("--index".to_owned());
            args.push(index.clone());
        }
        args.push("--listen".to_owned());
        args.push(spec.services.venti.listen_addr.clone());
        push_unit(
            &mut units,
            &gen_dir,
            "venti",
            UnitKind::Daemon,
            "/bin/ventisrv",
            args,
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
                format!("venti:{}", spec.services.venti.beacon_instance),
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
        service_files.insert("fossil.cfg".to_owned(), config.clone());
        let mut args = vec!["--dev".to_owned(), partition.to_owned()];
        if let Some(index_partition) = &spec.services.fossil.index_partition {
            args.push("--index".to_owned());
            args.push(index_partition.clone());
        }
        args.push("--budget".to_owned());
        args.push(spec.services.fossil.budget_mib.to_string());
        if let (Some(policy), Some(key)) =
            (&spec.services.fossil.rbac_policy, &spec.services.fossil.rbac_key)
        {
            args.push("--rbac".to_owned());
            args.push(policy.clone());
            args.push("--rbac-key".to_owned());
            args.push(key.clone());
        }
        args.push("--ctl".to_owned());
        args.push(spec.services.fossil.ctl_path.clone());
        args.push("--listen".to_owned());
        args.push(spec.services.fossil.listen_addr.clone());
        push_unit(
            &mut units,
            &gen_dir,
            "fossil",
            UnitKind::Daemon,
            "/bin/fossilsrv",
            args,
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
                format!("fossil:{}", spec.services.fossil.beacon_instance),
                "-p".to_owned(),
                extract_port(&spec.services.fossil.listen_addr, "564"),
                "-t".to_owned(),
                truncate_tag_csv(&spec.services.fossil.beacon_tags, 48),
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
                Arch::Riscv64 => "arch=riscv64",
            };
            let mode_flag = match spec.services.cpu.migration.mode {
                r9_nixcfg::schema::MigrationMode::Live => "--live",
                r9_nixcfg::schema::MigrationMode::Sim => "--sim",
            };
            push_unit(
                &mut units,
                &gen_dir,
                "migd",
                UnitKind::Daemon,
                "/bin/migd",
                vec![
                    "--serve".to_owned(),
                    mode_flag.to_owned(),
                    "--listen".to_owned(),
                    spec.services.cpu.migration.listen_addr.clone(),
                ],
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
        let desktop = &spec.services.desktop;
        let file = DesktopFile {
            launch: LaunchMeta {
                vdbar: desktop.vdbar_enable,
                workspaces: desktop.local_workspaces,
                autolaunch: desktop.auto_launch.clone(),
                startup_windows: desktop.startup_windows.clone(),
            },
            settings: desktop.settings.clone(),
            legacy: false,
        };
        let bytes = encode(&file).map_err(GenerationError::DesktopConfig)?;
        let config = String::from_utf8(bytes)
            .map_err(|_| GenerationError::DesktopConfig(CodecError::InvalidUtf8))?;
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

    if spec.services.desktop.plumber.enable {
        let plumbing = plumbing_rules(&spec.services.desktop.plumber);
        service_files.insert("plumbing".to_owned(), plumbing.clone());
        push_unit(
            &mut units,
            &gen_dir,
            "plumber",
            UnitKind::Daemon,
            "/bin/plumber",
            vec!["-f".to_owned(), "-p".to_owned(), format!("{svc_dir}/plumbing")],
            &plumbing,
        )?;
    }
    if spec.services.desktop.enable
        && spec.environment.system_packages.iter().any(|package| package == "cpusrv")
    {
        push_unit(
            &mut units,
            &gen_dir,
            "cpusrv",
            UnitKind::Daemon,
            "/bin/cpusrv",
            vec![
                "serve".to_owned(),
                "addr=0.0.0.0:17010".to_owned(),
                format!("dom={}", spec.domain),
                "factotum_rpc=/mnt/factotum/rpc".to_owned(),
            ],
            "",
        )?;
    }
    if spec.services.desktop.bar.enable {
        let bar = &spec.services.desktop.bar;
        let mut args = vec![
            "-p".to_owned(),
            bar.position.clone(),
            "-s".to_owned(),
            bar.separator.clone(),
        ];
        if bar.width > 0 {
            args.push("-w".to_owned());
            args.push(bar.width.to_string());
        }
        if bar.date_format != "%Y-%m-%d %H:%M" {
            args.push("-d".to_owned());
            args.push(bar.date_format.clone());
        }
        push_unit(&mut units, &gen_dir, "bar", UnitKind::Daemon, "/bin/bar", args, "")?;
    }
    if spec.services.desktop.fbcons.enable {
        push_unit(
            &mut units,
            &gen_dir,
            "fbcons",
            UnitKind::Daemon,
            "/bin/fbcons",
            Vec::new(),
            "",
        )?;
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

    if spec.services.audio.mux.enable {
        let mux = &spec.services.audio.mux;
        push_unit(
            &mut units,
            &gen_dir,
            "audiomux",
            UnitKind::Daemon,
            "/bin/audiomux",
            vec![
                "serve".to_owned(),
                format!("speed={}", mux.sample_rate),
                format!("channels={}", mux.channels),
                format!(
                    "sink=local:0:0:{}",
                    spec.services.audio.hw_delay_ms
                ),
            ],
            "",
        )?;
    }

    if spec.services.webfs.enable {
        let webfs = &spec.services.webfs;
        let mut args = vec!["-m".to_owned(), webfs.mount_point.clone()];
        if let Some(srv_name) = &webfs.srv_name {
            args.push("-s".to_owned());
            args.push(srv_name.clone());
        }
        args.push("-A".to_owned());
        args.push(webfs.user_agent.clone());
        push_unit(&mut units, &gen_dir, "webfs", UnitKind::Daemon, "/bin/webfs", args, "")?;
    }

    if spec.services.upas.enable {
        let upas = &spec.services.upas;
        let config = format!(
            "maildir={}\nfaceDict={}\nimap.enable={}\nimap.listenAddr={}\nsmtp.enable={}\n",
            upas.maildir,
            upas.face_dict,
            upas.imap.enable,
            upas.imap.listen_addr,
            upas.smtp_enable
        );
        service_files.insert("upas.cfg".to_owned(), config.clone());
        push_unit(
            &mut units,
            &gen_dir,
            "upas",
            UnitKind::Daemon,
            "/bin/upas",
            vec!["-m".to_owned(), "/mail/fs".to_owned()],
            &config,
        )?;
        if upas.imap.enable {
            push_unit(
                &mut units,
                &gen_dir,
                "upas-imap",
                UnitKind::Daemon,
                "/bin/upas",
                vec!["--listen".to_owned(), upas.imap.listen_addr.clone()],
                &config,
            )?;
        }
    }

    if spec.services.chat.enable {
        push_unit(
            &mut units,
            &gen_dir,
            "chat-rs",
            UnitKind::Daemon,
            "/bin/chat-rs",
            vec!["--serve".to_owned()],
            "",
        )?;
    }

    if spec.services.r9sl.enable {
        let r9sl = &spec.services.r9sl;
        let mut config = format!(
            "vcpus={}\nmemory_mib={}\nkernel={}\ninitramfs={}\nseamless_wayland={}\n",
            r9sl.vcpus, r9sl.memory_mib, r9sl.kernel, r9sl.initramfs, r9sl.seamless_wayland
        );
        for (tag, path) in &r9sl.shared_mounts {
            config.push_str(&format!("shared_mount.{tag}={path}\n"));
        }
        service_files.insert("r9sl.cfg".to_owned(), config.clone());
        let mut args = vec![
            "--kernel".to_owned(),
            r9sl.kernel.clone(),
            "--initrd".to_owned(),
            r9sl.initramfs.clone(),
            "--mem-mib".to_owned(),
            r9sl.memory_mib.to_string(),
        ];
        for (tag, path) in &r9sl.shared_mounts {
            args.push("--share".to_owned());
            args.push(format!("{tag}={path}"));
        }
        push_unit(&mut units, &gen_dir, "r9sl", UnitKind::Daemon, "/bin/r9sl", args, &config)?;
    }

    if spec.services.roads.enable {
        push_unit(
            &mut units,
            &gen_dir,
            "roadssrv",
            UnitKind::Daemon,
            "/bin/roadssrv",
            vec!["--listen".to_owned(), spec.services.roads.listen_addr.clone()],
            "",
        )?;
    }
    if spec.services.enrollsrv.enable {
        let enrollsrv = &spec.services.enrollsrv;
        let addr = host_port(&enrollsrv.listen_addr);
        push_unit(
            &mut units,
            &gen_dir,
            "enrollsrv",
            UnitKind::Daemon,
            "/bin/enrollsrv",
            vec![
                "serve".to_owned(),
                format!("addr={addr}"),
                format!("dom={}", spec.domain),
                format!("lifetime={}", enrollsrv.cert_ttl_hours.min(u16::MAX as u32)),
            ],
            "",
        )?;
    }
    if spec.services.crlsync.enable {
        let mut args = vec![
            "-i".to_owned(),
            spec.services.crlsync.poll_interval_sec.to_string(),
        ];
        if let Some(key_file) = &spec.services.crlsync.key_file {
            args.push("-k".to_owned());
            args.push(key_file.clone());
        }
        if spec.services.crlsync.sources.is_empty() {
            args.push(spec.domain.clone());
        } else {
            args.extend(spec.services.crlsync.sources.iter().cloned());
        }
        push_unit(&mut units, &gen_dir, "crlsync", UnitKind::Daemon, "/bin/crlsync", args, "")?;
    }
    if spec.services.cc_agent == "always" {
        push_unit(
            &mut units,
            &gen_dir,
            "r9-cc",
            UnitKind::Daemon,
            "/bin/r9-cc",
            Vec::new(),
            "",
        )?;
    } else if spec.services.cc_agent == "auto" {
        service_files.insert("ccAgent.auto".to_owned(), "auto\n".to_owned());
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

    if spec.programs.git.enable {
        let git = &spec.programs.git;
        let config = format!(
            "geometricFactor={}\npackCacheMiB={}\nallowFullRepack={}\ndefaultBranch={}\nuserName={}\nuserEmail={}\n",
            git.geometric_factor,
            git.pack_cache_mib,
            git.allow_full_repack,
            git.default_branch,
            git.user_name.as_deref().unwrap_or(""),
            git.user_email.as_deref().unwrap_or(""),
        );
        service_files.insert("git.cfg".to_owned(), config);
    }
    if spec.programs.rc.enable {
        service_files.insert("rc.cfg".to_owned(), rc_config_text(&spec.programs.rc));
    }
    if spec.programs.starship.enable {
        let starship = &spec.programs.starship;
        let config = starship_toml_text(starship);
        service_files.insert("starship.toml".to_owned(), config.clone());
        service_files.insert("starship.rc".to_owned(), starship_rc_script(&starship.mode));
        if starship.mode == "daemon" {
            push_unit(
                &mut units,
                &gen_dir,
                "starship",
                UnitKind::Daemon,
                "/bin/starship",
                vec![
                    "--daemon".to_owned(),
                    "-c".to_owned(),
                    format!("{svc_dir}/starship.toml"),
                ],
                &config,
            )?;
        }
    }
    service_files.insert("timezone".to_owned(), format!("{}\n", spec.time_zone));
    let mut env_vars = spec.environment.variables.clone();
    if spec.services.desktop.enable
        && spec.services.desktop.settings.shell.true_color
        && !env_vars.contains_key("COLORTERM")
    {
        env_vars.insert("COLORTERM".to_owned(), "truecolor".to_owned());
    }
    if spec.programs.starship.enable
        && let Some(path) = &spec.programs.starship.config_path
    {
        env_vars.insert("STARSHIP_CONFIG".to_owned(), path.clone());
    }
    let mut env_seed = String::new();
    for (key, value) in &env_vars {
        env_seed.push_str(&format!("{key}={value}\n"));
    }
    service_files.insert("env.seed".to_owned(), env_seed);
    let mut namespace_extra = String::new();
    for line in &spec.environment.namespace_extra_binds {
        namespace_extra.push_str(line);
        namespace_extra.push('\n');
    }
    if let Some(packages) = packages {
        for root in source_tree_guest_roots(packages) {
            namespace_extra.push_str(&format!("bind {gen_dir}{root} {root}\n"));
        }
    }
    service_files.insert("namespace.extra".to_owned(), namespace_extra);
    service_files.insert("plan9.ini.frag".to_owned(), plan9_ini_fragment(spec));

    if let Some(packages) = packages {
        for unit in &mut units {
            if let Some(pkg) = packages.find_for_binary(&unit.id, &unit.bin) {
                let mut hasher = Blake3::new();
                hasher.update(unit.unit_hash.as_bytes());
                hasher.update(b"\0pkg\0");
                hasher.update(pkg.name.as_bytes());
                hasher.update(b"\0");
                hasher.update(pkg.version.as_bytes());
                hasher.update(b"\0");
                hasher.update(&pkg.venti_score);
                let full = hex_lower(&hasher.finalize());
                unit.unit_hash = full[..32].to_owned();
            }
        }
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
        package_count: packages.map(ResolvedGenerationPackages::package_count).unwrap_or(0),
        initrd_digest: packages.map(ResolvedGenerationPackages::initrd_digest),
        initrd_rebuild_required: false,
    })
}

/// A compiled bundle must have unique, nonempty unit IDs.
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

    let mut hasher = Blake3::new();
    hasher.update(bin.as_bytes());
    hasher.update(&[0]);
    for arg in &args {
        let normalized = normalize_generation_path(arg, gen_dir);
        hasher.update(normalized.as_bytes());
        hasher.update(&[0]);
    }
    hasher.update(cfg_payload.as_bytes());
    let full = hex_lower(&hasher.finalize());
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
    const MARKER: &str = "/generations/gen-";
    let masked = arg.replace(gen_dir, "<generation>");
    if let Some(index) = masked.find(MARKER) {
        let (prefix, rest) = masked.split_at(index + MARKER.len());
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if (4..=10).contains(&digits) {
            return format!("{prefix}XXXX{}", &rest[digits..]);
        }
    }
    masked
}

pub fn serialize_manifest(compiled: &CompiledGeneration, spec: &NodeSpec) -> String {
    let kernel = spec
        .kernel_params
        .iter()
        .map(|param| escape_field(param))
        .collect::<Vec<_>>()
        .join("|");
    let mut out = format!(
        "# version=1 gen={} sysname={} domain={} arch={} nvram={} rootfs={} kernel={} unlock={} digest={}\n",
        compiled.gen_num,
        escape_field(&spec.sysname),
        escape_field(&spec.domain),
        spec.arch.as_str(),
        escape_field(&spec.nvram_partition),
        spec.rootfs_score.as_deref().map(escape_field).unwrap_or_default(),
        kernel,
        spec.unlock_policy.as_str(),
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
        arch: header.arch,
        nvram: header.nvram,
        rootfs: header.rootfs,
        kernel_params: header.kernel_params,
        unlock_policy: header.unlock_policy,
        digest: header.digest,
        units,
    })
}

struct ManifestHeader {
    version: u32,
    gen_num: u32,
    sysname: String,
    domain: String,
    arch: Arch,
    nvram: String,
    rootfs: Option<String>,
    kernel_params: Vec<String>,
    unlock_policy: UnlockPolicy,
    digest: String,
}

fn parse_manifest_header(rest: &str, line: usize) -> Result<ManifestHeader, GenerationError> {
    let fields = parse_fields(rest, line, "version header")?;
    expect_fields_with_optional(
        &fields,
        &["version", "gen", "sysname", "domain", "arch", "nvram", "rootfs", "kernel", "digest"],
        &["unlock"],
        "version header",
    )?;
    let version = parse_u32(&fields, "version", line)?;
    if version != 1 {
        return Err(GenerationError::InvalidManifestVersion(version));
    }
    let gen_num = parse_u32(&fields, "gen", line)?;
    let sysname = fields.get("sysname").unwrap().clone();
    let domain = fields.get("domain").unwrap().clone();
    let arch = Arch::parse(fields.get("arch").unwrap()).ok_or_else(|| {
        GenerationError::Manifest { line, message: "unknown system.arch".to_owned() }
    })?;
    let nvram = fields.get("nvram").unwrap().clone();
    let rootfs = match fields.get("rootfs").unwrap().as_str() {
        "" => None,
        value => Some(value.to_owned()),
    };
    let kernel_params = match fields.get("kernel").unwrap().as_str() {
        "" => Vec::new(),
        raw => raw
            .split('|')
            .map(unescape_field)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|message| GenerationError::Manifest { line, message })?,
    };
    let unlock_policy = match fields.get("unlock") {
        None => UnlockPolicy::Passphrase,
        Some(value) => parse_unlock_policy(value).ok_or_else(|| GenerationError::Manifest {
            line,
            message: format!("unknown unlock policy '{value}'"),
        })?,
    };
    let digest = fields.get("digest").unwrap().clone();
    validate_hex("digest", &digest, 64)?;
    Ok(ManifestHeader {
        version,
        gen_num,
        sysname,
        domain,
        arch,
        nvram,
        rootfs,
        kernel_params,
        unlock_policy,
        digest,
    })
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
                | "arch"
                | "nvram"
                | "rootfs"
                | "kernel"
                | "unlock"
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

fn expect_fields_with_optional(
    fields: &BTreeMap<String, String>,
    expected: &[&'static str],
    optional: &[&'static str],
    record: &'static str,
) -> Result<(), GenerationError> {
    for &field in expected {
        if !fields.contains_key(field) {
            return Err(GenerationError::InvalidManifestField { record, field });
        }
    }
    if let Some(unknown) = fields
        .keys()
        .find(|field| !expected.contains(&field.as_str()) && !optional.contains(&field.as_str()))
    {
        return Err(GenerationError::UnknownManifestField { record, field: unknown.clone() });
    }
    Ok(())
}

fn parse_unlock_policy(value: &str) -> Option<UnlockPolicy> {
    match value {
        "passphrase" => Some(UnlockPolicy::Passphrase),
        "platform-seed" => Some(UnlockPolicy::PlatformSeed),
        "ephemeral" => Some(UnlockPolicy::Ephemeral),
        "dual-operator" => Some(UnlockPolicy::DualOperator),
        _ => None,
    }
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

fn plumbing_rules(plumber: &r9_nixcfg::schema::DesktopPlumberSpec) -> String {
    let mut out = String::new();
    for file in &plumber.rules_files {
        out.push_str(&format!("include {file}\n"));
    }
    for rule in &plumber.extra_rules {
        out.push_str(rule);
        out.push('\n');
    }
    out
}

fn host_port(address: &str) -> String {
    if let Some(rest) = address.strip_prefix("tcp!") {
        let parts: Vec<&str> = rest.split('!').collect();
        if parts.len() == 2 {
            let host = if parts[0] == "*" { "0.0.0.0" } else { parts[0] };
            return format!("{host}:{}", parts[1]);
        }
    }
    address.to_owned()
}

fn plan9_ini_fragment(spec: &NodeSpec) -> String {
    let boot_device =
        spec.boot_root.device.as_deref().or(spec.services.fossil.partition.as_deref());
    let boot_index =
        spec.boot_root.index_device.as_deref().or(spec.services.fossil.index_partition.as_deref());
    let bootargs = if spec.boot_root.method == "fossil" {
        match (boot_device, boot_index) {
            (Some(device), Some(index)) => format!("fossil!{device}!{index}"),
            (Some(device), None) => format!("fossil!{device}"),
            (None, _) => "fossil".to_owned(),
        }
    } else {
        spec.boot_root.method.clone()
    };
    format!(
        "bootargs={bootargs}\nfossilbudget={}\nmeshscale={}\ndebug={}\nsmp={}\nconsole={}\naeadloopback={}\nr9_unlock={}\n",
        spec.boot_root.budget_mib,
        spec.discover.mesh_scale.as_deref().unwrap_or(""),
        spec.boot_debug.flags.join(","),
        spec.boot_debug.smp,
        spec.boot_debug.console,
        spec.boot_debug.aead_loopback,
        spec.unlock_policy.as_str(),
    )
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

fn rc_config_text(rc: &RcSpec) -> String {
    let mut lines = Vec::new();
    lines.push(format!("autosuggest.enable = {}", rc.autosuggest.enable));
    let sources: Vec<String> =
        rc.autosuggest.sources.iter().map(|source| rc_quote(source)).collect();
    lines.push(format!("autosuggest.sources = {}", rc_format_list(&sources)));
    let dirs: Vec<String> = rc.completions.dirs.iter().map(|dir| rc_quote(dir)).collect();
    lines.push(format!("completions.dirs = {}", rc_format_list(&dirs)));
    lines.push(format!("completions.enable = {}", rc.completions.enable));
    lines.push(format!("completions.menu = {}", rc.completions.menu));
    lines.push(format!("enable = {}", rc.enable));
    lines.push(format!("history.enable = {}", rc.history.enable));
    lines.push(format!("history.ignoreDuplicates = {}", rc.history.ignore_duplicates));
    lines.push(format!("history.ignoreSpace = {}", rc.history.ignore_space));
    lines.push(format!("history.maxEntries = {}", rc.history.max_entries));
    lines.push(format!(
        "history.path = {}",
        rc.history.path.as_deref().map(rc_quote).unwrap_or_else(|| "null".to_owned())
    ));
    lines.push(format!("lineEditor = {}", rc_quote(&rc.line_editor)));
    lines.push(format!("syntaxHighlight.enable = {}", rc.syntax_highlight.enable));
    let colors = &rc.syntax_highlight.colors;
    for (role, color) in [
        ("commandValid", &colors.command_valid),
        ("commandInvalid", &colors.command_invalid),
        ("keyword", &colors.keyword),
        ("variable", &colors.variable),
        ("string", &colors.string),
        ("operator", &colors.operator),
        ("redirect", &colors.redirect),
        ("comment", &colors.comment),
        ("error", &colors.error),
        ("suggestion", &colors.suggestion),
        ("menuSelectedBg", &colors.menu_selected_bg),
        ("menuSelectedFg", &colors.menu_selected_fg),
    ] {
        if let Some(color) = color {
            lines.push(format!(
                "syntaxHighlight.colors.{role} = {}",
                rc_quote(&rc_color_hex(color))
            ));
        }
    }
    lines.push(format!("trueColor = {}", rc.true_color));
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn rc_quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn rc_format_list(items: &[String]) -> String {
    if items.is_empty() {
        return "[]".to_owned();
    }
    format!("[ {} ]", items.join(" "))
}

fn rc_color_hex(value: &str) -> String {
    if value.len() == 7 && value.starts_with('#') {
        format!("#{}", value[1..].to_ascii_lowercase())
    } else {
        value.to_owned()
    }
}

fn starship_rc_script(mode: &str) -> String {
    let prompt_line = |daemon: bool| -> &'static str {
        if daemon {
            "prompt=`{/bin/starship prompt --daemon-path /srv/starship --status=$status --cmd-duration=$r9_cmd_ms}"
        } else {
            "prompt=`{/bin/starship prompt --status=$status --cmd-duration=$r9_cmd_ms}"
        }
    };
    let mut out = String::from("# r9-starship rc prompt glue (generated by `r9-starship init rc`)\n");
    out.push_str("fn prompt {\n");
    out.push_str("\tif(~ $#r9_cmd_ms 0) r9_cmd_ms=0\n");
    out.push_str("\tifs='' {\n");
    if mode == "oneshot" {
        out.push_str(&format!("\t\t{}\n", prompt_line(false)));
    } else {
        // "daemon" uses auto so a missing /srv/starship falls back to one-shot prompt.
        out.push_str("\t\tif(test -e /srv/starship) {\n");
        out.push_str(&format!("\t\t\t{}\n", prompt_line(true)));
        out.push_str("\t\t}\n");
        out.push_str("\t\tif not {\n");
        out.push_str(&format!("\t\t\t{}\n", prompt_line(false)));
        out.push_str("\t\t}\n");
    }
    out.push_str("\t}\n");
    out.push_str("}\n");
    out
}

fn starship_toml_text(spec: &StarshipSpec) -> String {
    let settings = &spec.settings;
    let mut root = TomlTable::default();
    if let Some(preset) = &spec.preset {
        root.set_string("preset", preset);
    }
    root.set_opt_string("format", &settings.format);
    root.set_opt_string("right_format", &settings.right_format);
    root.set_bool_if("add_newline", settings.add_newline, true);
    root.set_int_if("command_timeout", settings.command_timeout_ms, 500);
    root.set_opt_string("palette", &settings.palette);

    if !settings.palettes.is_empty() {
        let palettes = root.table_mut("palettes");
        for (name, colors) in &settings.palettes {
            let palette = palettes.table_mut(name);
            for (key, value) in colors {
                palette.set_string(key, value);
            }
        }
    }

    let modules = &settings.modules;

    let mut character = TomlTable::default();
    character.set_bool_if("disabled", modules.character.disabled, false);
    character.set_opt_string("format", &modules.character.format);
    character.set_opt_string("success_symbol", &modules.character.success_symbol);
    character.set_opt_string("error_symbol", &modules.character.error_symbol);
    root.insert_module("character", character);

    let mut directory = TomlTable::default();
    directory.set_bool_if("disabled", modules.directory.disabled, false);
    directory.set_opt_string("format", &modules.directory.format);
    directory.set_opt_string("style", &modules.directory.style);
    directory.set_int_if("truncation_length", modules.directory.truncation_length, 3);
    directory.set_opt_string("truncation_symbol", &modules.directory.truncation_symbol);
    directory.set_bool_if("truncate_to_repo", modules.directory.truncate_to_repo, true);
    directory.set_bool_if("read_only", modules.directory.read_only, false);
    directory.set_opt_string("read_only_style", &modules.directory.read_only_style);
    directory.set_opt_string("home_symbol", &modules.directory.home_symbol);
    if !modules.directory.substitutions.is_empty() {
        let substitutions = directory.table_mut("substitutions");
        for (from, to) in &modules.directory.substitutions {
            substitutions.set_string(from, to);
        }
    }
    root.insert_module("directory", directory);

    let mut git_branch = TomlTable::default();
    git_branch.set_bool_if("disabled", modules.git_branch.disabled, false);
    git_branch.set_opt_string("format", &modules.git_branch.format);
    git_branch.set_opt_string("symbol", &modules.git_branch.symbol);
    git_branch.set_opt_string("style", &modules.git_branch.style);
    git_branch.set_int_if("truncation_length", modules.git_branch.truncation_length, 0);
    git_branch.set_bool_if("only_attached", modules.git_branch.only_attached, false);
    root.insert_module("git_branch", git_branch);

    let mut git_status = TomlTable::default();
    git_status.set_bool_if("disabled", modules.git_status.disabled, false);
    git_status.set_opt_string("format", &modules.git_status.format);
    git_status.set_opt_string("style", &modules.git_status.style);
    git_status.set_opt_string("conflicted", &modules.git_status.conflicted);
    git_status.set_opt_string("ahead", &modules.git_status.ahead);
    git_status.set_opt_string("behind", &modules.git_status.behind);
    git_status.set_opt_string("diverged", &modules.git_status.diverged);
    git_status.set_opt_string("untracked", &modules.git_status.untracked);
    git_status.set_opt_string("stashed", &modules.git_status.stashed);
    git_status.set_opt_string("modified", &modules.git_status.modified);
    git_status.set_opt_string("staged", &modules.git_status.staged);
    git_status.set_opt_string("renamed", &modules.git_status.renamed);
    git_status.set_opt_string("deleted", &modules.git_status.deleted);
    root.insert_module("git_status", git_status);

    let mut username = TomlTable::default();
    username.set_bool_if("disabled", modules.username.disabled, false);
    username.set_bool_if("show_always", modules.username.show_always, false);
    username.set_opt_string("format", &modules.username.format);
    username.set_opt_string("style_user", &modules.username.style_user);
    username.set_opt_string("style_root", &modules.username.style_root);
    root.insert_module("username", username);

    let mut hostname = TomlTable::default();
    hostname.set_bool_if("disabled", modules.hostname.disabled, false);
    hostname.set_bool_if("ssh_only", modules.hostname.ssh_only, true);
    hostname.set_opt_string("format", &modules.hostname.format);
    hostname.set_opt_string("style", &modules.hostname.style);
    hostname.set_int_if("trim_at", modules.hostname.trim_at, 0);
    root.insert_module("hostname", hostname);

    let mut cmd_duration = TomlTable::default();
    cmd_duration.set_bool_if("disabled", modules.cmd_duration.disabled, false);
    cmd_duration.set_int_if("min_time", modules.cmd_duration.min_time, 2000);
    cmd_duration.set_opt_string("format", &modules.cmd_duration.format);
    cmd_duration.set_opt_string("style", &modules.cmd_duration.style);
    cmd_duration.set_bool_if("show_milliseconds", modules.cmd_duration.show_milliseconds, false);
    root.insert_module("cmd_duration", cmd_duration);

    let mut status = TomlTable::default();
    status.set_bool_if("disabled", modules.status.disabled, false);
    status.set_opt_string("format", &modules.status.format);
    status.set_opt_string("symbol", &modules.status.symbol);
    status.set_opt_string("style", &modules.status.style);
    status.set_bool_if("map_symbol", modules.status.map_symbol, false);
    root.insert_module("status", status);

    let mut time = TomlTable::default();
    time.set_bool_if("disabled", modules.time.disabled, false);
    time.set_opt_string("format", &modules.time.format);
    time.set_opt_string("style", &modules.time.style);
    time.set_opt_string("time_format", &modules.time.time_format);
    time.set_bool_if("use_12hr", modules.time.use_12hr, false);
    root.insert_module("time", time);

    let mut jobs = TomlTable::default();
    jobs.set_bool_if("disabled", modules.jobs.disabled, false);
    jobs.set_opt_string("format", &modules.jobs.format);
    jobs.set_opt_string("symbol", &modules.jobs.symbol);
    jobs.set_opt_string("style", &modules.jobs.style);
    jobs.set_int_if("threshold", modules.jobs.threshold, 1);
    root.insert_module("jobs", jobs);

    let mut rust = TomlTable::default();
    rust.set_bool_if("disabled", modules.rust.disabled, false);
    rust.set_opt_string("format", &modules.rust.format);
    rust.set_opt_string("symbol", &modules.rust.symbol);
    rust.set_opt_string("style", &modules.rust.style);
    rust.set_strings_if("detect_extensions", &modules.rust.detect_extensions, &["rs"]);
    rust.set_strings_if("detect_files", &modules.rust.detect_files, &["Cargo.toml"]);
    root.insert_module("rust", rust);

    let mut nix_shell = TomlTable::default();
    nix_shell.set_bool_if("disabled", modules.nix_shell.disabled, false);
    nix_shell.set_opt_string("format", &modules.nix_shell.format);
    nix_shell.set_opt_string("symbol", &modules.nix_shell.symbol);
    nix_shell.set_opt_string("style", &modules.nix_shell.style);
    nix_shell.set_opt_string("impure_msg", &modules.nix_shell.impure_msg);
    nix_shell.set_opt_string("pure_msg", &modules.nix_shell.pure_msg);
    root.insert_module("nix_shell", nix_shell);

    let mut memory_usage = TomlTable::default();
    memory_usage.set_bool_if("disabled", modules.memory_usage.disabled, false);
    memory_usage.set_int_if("threshold", modules.memory_usage.threshold, 75);
    memory_usage.set_opt_string("format", &modules.memory_usage.format);
    memory_usage.set_opt_string("symbol", &modules.memory_usage.symbol);
    memory_usage.set_opt_string("style", &modules.memory_usage.style);
    root.insert_module("memory_usage", memory_usage);

    let mut r9_mesh = TomlTable::default();
    r9_mesh.set_bool_if("disabled", modules.r9_mesh.disabled, false);
    r9_mesh.set_opt_string("format", &modules.r9_mesh.format);
    r9_mesh.set_opt_string("symbol", &modules.r9_mesh.symbol);
    r9_mesh.set_opt_string("style", &modules.r9_mesh.style);
    root.insert_module("r9_mesh", r9_mesh);

    let mut r9_generation = TomlTable::default();
    r9_generation.set_bool_if("disabled", modules.r9_generation.disabled, false);
    r9_generation.set_opt_string("format", &modules.r9_generation.format);
    r9_generation.set_opt_string("symbol", &modules.r9_generation.symbol);
    r9_generation.set_opt_string("style", &modules.r9_generation.style);
    root.insert_module("r9_generation", r9_generation);

    insert_starship_entries(&mut root, "env_var", &settings.env_var);
    insert_starship_entries(&mut root, "custom", &settings.custom);

    let mut out = toml_write_table(&root);
    if let Some(extra) = &spec.extra_toml {
        if !out.is_empty() {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            if !extra.is_empty() && !extra.starts_with('\n') && !out.ends_with("\n\n") {
                out.push('\n');
            }
        }
        out.push_str(extra);
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

fn insert_starship_entries(
    root: &mut TomlTable,
    key: &str,
    entries: &BTreeMap<String, StarshipEntrySpec>,
) {
    if entries.is_empty() {
        return;
    }
    let parent = root.table_mut(key);
    for (name, entry) in entries {
        let table = parent.table_mut(name);
        for (field, value) in &entry.fields {
            let value = match value {
                StarshipEntryValue::Str(text) => TomlValue::String(text.clone()),
                StarshipEntryValue::Bool(flag) => TomlValue::Bool(*flag),
                StarshipEntryValue::Int(number) => TomlValue::Integer(*number),
                StarshipEntryValue::Null | StarshipEntryValue::Other(_) => continue,
            };
            table.scalars.insert(field.clone(), value);
        }
    }
}

#[derive(Clone, Debug)]
enum TomlValue {
    String(String),
    Integer(i64),
    Bool(bool),
    StringArray(Vec<String>),
}

#[derive(Clone, Debug, Default)]
struct TomlTable {
    scalars: BTreeMap<String, TomlValue>,
    tables: BTreeMap<String, TomlTable>,
}

impl TomlTable {
    fn is_empty(&self) -> bool {
        self.scalars.is_empty() && self.tables.is_empty()
    }

    fn set_string(&mut self, key: &str, value: &str) {
        self.scalars.insert(key.to_owned(), TomlValue::String(value.to_owned()));
    }

    fn set_opt_string(&mut self, key: &str, value: &Option<String>) {
        if let Some(value) = value {
            self.set_string(key, value);
        }
    }

    fn set_bool_if(&mut self, key: &str, value: bool, default: bool) {
        if value != default {
            self.scalars.insert(key.to_owned(), TomlValue::Bool(value));
        }
    }

    fn set_int_if(&mut self, key: &str, value: i64, default: i64) {
        if value != default {
            self.scalars.insert(key.to_owned(), TomlValue::Integer(value));
        }
    }

    fn set_strings_if(&mut self, key: &str, value: &[String], default: &[&str]) {
        let matches = value.len() == default.len()
            && value.iter().zip(default).all(|(actual, expected)| actual.as_str() == *expected);
        if !matches {
            self.scalars.insert(key.to_owned(), TomlValue::StringArray(value.to_vec()));
        }
    }

    fn table_mut(&mut self, key: &str) -> &mut TomlTable {
        self.tables.entry(key.to_owned()).or_default()
    }

    fn insert_module(&mut self, key: &str, table: TomlTable) {
        if !table.is_empty() {
            self.tables.insert(key.to_owned(), table);
        }
    }
}

fn toml_quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 || ch == '\u{7f}' => {
                out.push_str(&format!("\\u{:04X}", ch as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn toml_key(key: &str) -> String {
    let bare = !key.is_empty()
        && key.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    if bare { key.to_owned() } else { toml_quote(key) }
}

fn toml_format_value(value: &TomlValue) -> String {
    match value {
        TomlValue::String(text) => toml_quote(text),
        TomlValue::Integer(number) => number.to_string(),
        TomlValue::Bool(flag) => flag.to_string(),
        TomlValue::StringArray(items) => {
            let rendered: Vec<String> = items.iter().map(|item| toml_quote(item)).collect();
            format!("[{}]", rendered.join(", "))
        }
    }
}

fn toml_write_scalars(table: &TomlTable, out: &mut String) {
    for (key, value) in &table.scalars {
        out.push_str(&toml_key(key));
        out.push_str(" = ");
        out.push_str(&toml_format_value(value));
        out.push('\n');
    }
}

fn toml_write_children(
    children: &BTreeMap<String, TomlTable>,
    path: &[String],
    out: &mut String,
) {
    for (key, child) in children {
        if child.is_empty() {
            continue;
        }
        let mut next = path.to_vec();
        next.push(key.clone());
        if child.scalars.is_empty() && !child.tables.is_empty() {
            toml_write_children(&child.tables, &next, out);
            continue;
        }
        if !out.is_empty() && !out.ends_with("\n\n") {
            out.push('\n');
        }
        out.push('[');
        for (index, segment) in next.iter().enumerate() {
            if index > 0 {
                out.push('.');
            }
            out.push_str(&toml_key(segment));
        }
        out.push_str("]\n");
        toml_write_scalars(child, out);
        toml_write_children(&child.tables, &next, out);
    }
}

fn toml_write_table(root: &TomlTable) -> String {
    let mut out = String::new();
    toml_write_scalars(root, &mut out);
    toml_write_children(&root.tables, &[], &mut out);
    out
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

/// `gen-NNNN`, or its number alone, as the generation it names.
pub fn generation_number(id: &str) -> Option<u32> {
    let trimmed = id.trim();
    gen_number(trimmed).or_else(|| trimmed.parse().ok())
}

fn gen_number(gen_id: &str) -> Option<u32> {
    gen_id.strip_prefix("gen-")?.parse().ok()
}

/// The dedicated factory installer generation, always retained in the
/// boot menu and never written to `/cfg/r9/current` by normal switch/rollback.
pub const INSTALLER_GEN_NUM: u32 = 0;
pub const INSTALLER_GEN_ID: &str = "gen-0000";
pub const INSTALLER_MENU_LABEL: &str = "Factory installer — erases node on apply";
/// Marker written only after an install (and refreshed when the configured
/// current generation changes) to authorize configured boot.
pub const INSTALL_COMPLETE_REL_PATH: &str = "cfg/r9/install-complete";
pub const INSTALL_COMPLETE_HEADER: &str = "R9INSTALL01";
pub const DEFAULT_CONFIG_PATH: &str = "/cfg/r9/configuration.nix";
pub const BOOT_UNLOCK_PARAM: &str = "r9_unlock=";

/// Validated content of `/cfg/r9/install-complete`:
///
/// ```text
/// R9INSTALL01
/// gen-0001
/// <64 lowercase hex BLAKE3 digest of that generation>
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallCompleteMarker {
    pub generation: String,
    pub generation_num: u32,
    pub digest: String,
}

impl InstallCompleteMarker {
    pub fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()? != INSTALL_COMPLETE_HEADER {
            return None;
        }
        let generation = lines.next()?;
        let generation_num = parse_canonical_generation_id(generation)?;
        if generation_num == INSTALLER_GEN_NUM {
            return None;
        }
        let digest = lines.next()?;
        if !is_blake3_hex(digest) || lines.next().is_some() {
            return None;
        }
        Some(Self {
            generation: format!("gen-{generation_num:04}"),
            generation_num,
            digest: digest.to_owned(),
        })
    }

    pub fn render(&self) -> String {
        format!("{INSTALL_COMPLETE_HEADER}\n{}\n{}\n", self.generation, self.digest)
    }
}

pub fn parse_install_complete_marker(text: &str) -> Option<InstallCompleteMarker> {
    InstallCompleteMarker::parse(text)
}

pub fn format_install_complete_marker(generation_num: u32, digest: &str) -> Option<String> {
    if generation_num == INSTALLER_GEN_NUM || !is_blake3_hex(digest) {
        return None;
    }
    Some(format!(
        "{INSTALL_COMPLETE_HEADER}\ngen-{generation_num:04}\n{digest}\n"
    ))
}

fn parse_canonical_generation_id(value: &str) -> Option<u32> {
    let trimmed = value.trim();
    let rest = trimmed.strip_prefix("gen-")?;
    if rest.is_empty() || !rest.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number: u32 = rest.parse().ok()?;
    (format!("gen-{number:04}") == trimmed).then_some(number)
}

fn is_blake3_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// One generation's boot-menu projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootEntry {
    pub gen_num: u32,
    pub sysname: String,
    pub arch: Arch,
    pub nvram: String,
    pub rootfs: Option<String>,
    pub kernel_params: Vec<String>,
}

impl BootEntry {
    pub fn from_manifest(manifest: &Manifest) -> Self {
        let mut kernel_params = manifest.kernel_params.clone();
        if !kernel_params.iter().any(|param| param.starts_with(BOOT_UNLOCK_PARAM)) {
            kernel_params.push(format!("{BOOT_UNLOCK_PARAM}{}", manifest.unlock_policy.as_str()));
        }
        Self {
            gen_num: manifest.gen_num,
            sysname: manifest.sysname.clone(),
            arch: manifest.arch,
            nvram: manifest.nvram.clone(),
            rootfs: manifest.rootfs.clone(),
            kernel_params,
        }
    }

    pub fn is_installer(&self) -> bool {
        self.gen_num == INSTALLER_GEN_NUM
    }

    /// Selected-generation unlock policy carried in the stanza's synthetic
    /// `r9_unlock=` kernel parameter (legacy manual BootEntry values default
    /// to passphrase; the factory installer defaults to ephemeral).
    pub fn unlock_policy(&self) -> UnlockPolicy {
        if let Some(policy) = self.kernel_params.iter().rev().find_map(|param| {
            param.strip_prefix(BOOT_UNLOCK_PARAM).and_then(parse_unlock_policy)
        }) {
            return policy;
        }
        if self.is_installer() { UnlockPolicy::Ephemeral } else { UnlockPolicy::Passphrase }
    }
}

/// Maps a boot key to the underscore form the kernel and activation read,
/// accepting legacy dotted `r9.*` spellings.
pub fn canonical_plan9_key(key: &str) -> Option<&'static str> {
    match key.trim() {
        "r9_generation" | "r9.generation" => Some("r9_generation"),
        "r9_nvram" | "r9.nvram" => Some("r9_nvram"),
        "r9_rootfs" | "r9.rootfs" => Some("r9_rootfs"),
        "r9_config" | "r9.config" => Some("r9_config"),
        "r9_unlock" | "r9.unlock" => Some("r9_unlock"),
        _ => None,
    }
}

/// Rewrites legacy dotted `r9.*` keys to the underscore keys boot reads,
/// leaving comments, sections and real kernel parameters untouched.
pub fn normalize_plan9_ini(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let newline = if line.ends_with('\n') { "\n" } else { "" };
        let body = line.trim_end_matches('\n');
        let trimmed = body.trim_start();
        let replacement = if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
            None
        } else {
            body.split_once('=').and_then(|(key, value)| {
                canonical_plan9_key(key).map(|canonical| {
                    let indent = &body[..body.len() - trimmed.len()];
                    format!("{indent}{canonical}={value}")
                })
            })
        };
        match replacement {
            Some(line) => {
                out.push_str(&line);
                out.push_str(newline);
            }
            None => out.push_str(line),
        }
    }
    out
}

/// Parses plan9.ini key=value lines, normalizing legacy dotted aliases.
pub fn parse_plan9_ini_keys(text: &str) -> BTreeMap<String, String> {
    let mut keys = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = canonical_plan9_key(key).unwrap_or(key.trim()).to_owned();
        keys.insert(key, value.trim().to_owned());
    }
    keys
}

/// Build the `9fat/plan9.ini` rollback menu newest first. Keep the requested
/// default even outside the limit, always retain gen-0000 (factory
/// installer), or default to the newest entry if the requested default is
/// absent.
pub fn synthesize_plan9_ini(
    entries: &[BootEntry],
    default_gen: u32,
    max_generations: usize,
) -> String {
    let installer = entries.iter().find(|entry| entry.gen_num == INSTALLER_GEN_NUM);
    let mut configured: Vec<&BootEntry> =
        entries.iter().filter(|entry| entry.gen_num != INSTALLER_GEN_NUM).collect();
    configured.sort_by_key(|entry| std::cmp::Reverse(entry.gen_num));
    configured.truncate(max_generations.max(1));
    if !configured.iter().any(|entry| entry.gen_num == default_gen)
        && let Some(default) = entries
            .iter()
            .find(|entry| entry.gen_num == default_gen && entry.gen_num != INSTALLER_GEN_NUM)
    {
        configured.push(default);
    }
    configured.sort_by_key(|entry| std::cmp::Reverse(entry.gen_num));
    let mut selected = configured;
    if let Some(entry) = installer {
        selected.push(entry);
    }
    if selected.is_empty() {
        selected.extend(entries.iter());
    }
    let default_entry = entries.iter().find(|entry| entry.gen_num == default_gen);
    let effective_default = default_entry
        .or_else(|| selected.first().copied())
        .or_else(|| installer);

    let mut ini = String::from("# Generated by r9-rebuild: generation rollback menu\n[menu]\n");
    for entry in &selected {
        if entry.is_installer() {
            ini.push_str(&format!(
                "menuitem=gen{:04}, {INSTALLER_MENU_LABEL}\n",
                entry.gen_num
            ));
        } else {
            ini.push_str(&format!(
                "menuitem=gen{:04}, Plan r9 Generation {:04} ({}) [{}]\n",
                entry.gen_num,
                entry.gen_num,
                entry.sysname,
                entry.arch.as_str(),
            ));
        }
    }
    if let Some(default) = effective_default {
        ini.push_str(&format!("menudefault=gen{:04},3\n\n", default.gen_num));
    }

    for entry in &selected {
        let kernel = match entry.arch {
            Arch::X86_64 => "9pc64",
            Arch::Aarch64 => "9virt64",
            Arch::Riscv64 => "9rv264",
        };
        ini.push_str(&format!("[gen{:04}]\n", entry.gen_num));
        ini.push_str(&format!("bootfile={kernel}\n"));
        ini.push_str(&format!("sysname={}\n", entry.sysname));
        ini.push_str(&format!("r9_generation=gen-{:04}\n", entry.gen_num));
        ini.push_str(&format!("r9_nvram={}\n", entry.nvram));
        if let Some(rootfs) = &entry.rootfs {
            ini.push_str(&format!("r9_rootfs={rootfs}\n"));
        }
        ini.push_str(&format!("r9_config={DEFAULT_CONFIG_PATH}\n"));
        let mut has_unlock = false;
        for param in &entry.kernel_params {
            if param.starts_with(BOOT_UNLOCK_PARAM) {
                has_unlock = true;
            }
            ini.push_str(&format!("{param}\n"));
        }
        if !has_unlock {
            ini.push_str(&format!("{BOOT_UNLOCK_PARAM}{}\n", entry.unlock_policy().as_str()));
        }
        let rootfs_alias = entry
            .rootfs
            .as_ref()
            .map(|rootfs| format!(" r9.rootfs={rootfs}"))
            .unwrap_or_default();
        ini.push_str(&format!(
            "# legacy dotted aliases accepted: r9.generation=gen-{:04} r9.nvram={}{} r9.config={DEFAULT_CONFIG_PATH}\n",
            entry.gen_num, entry.nvram, rootfs_alias
        ));
        ini.push('\n');
    }
    ini
}

/// A generation tree rooted at a testable directory path.  On r9 the root is
/// `""`; host tests pass a temporary directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerationRoot {
    root: PathBuf,
    /// Whether a package binary whose blob the store lacks may be written
    /// as a text placeholder: a host test's allowance, and nothing else's.
    stub_blobs: bool,
}

/// One entry of the on-disk generation listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerationInfo {
    pub gen_num: u32,
    pub gen_id: String,
    pub manifest: Manifest,
    pub current: bool,
    pub package_count: usize,
    pub initrd_digest: Option<String>,
}

impl GenerationRoot {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let root = if root.as_os_str().is_empty() { PathBuf::from("/") } else { root };
        Self { root, stub_blobs: false }
    }

    /// Lets a generation carry a text placeholder in place of a package
    /// binary whose blob the store does not hold: for a host test, which
    /// has no store.  Nothing on a system asks for this.
    pub fn with_stub_blobs(mut self) -> Self {
        self.stub_blobs = true;
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn generations_dir(&self) -> PathBuf {
        self.root.join("cfg/r9/generations")
    }

    pub fn current_path(&self) -> PathBuf {
        self.root.join("cfg/r9/current")
    }

    pub fn plan9_ini_path(&self) -> PathBuf {
        self.root.join("n/9fat/plan9.ini")
    }

    pub fn install_complete_path(&self) -> PathBuf {
        self.root.join(INSTALL_COMPLETE_REL_PATH)
    }

    /// Whether the dedicated gen-0000 installer generation is present.
    pub fn installer_present(&self) -> bool {
        self.gen_path(INSTALLER_GEN_NUM).is_dir()
    }

    /// The BLAKE3 digest recorded for `gen_num` (`digest.blake3`, else the
    /// manifest header digest).
    pub fn generation_digest(&self, gen_num: u32) -> Option<String> {
        if let Ok(text) = fs::read_to_string(self.gen_path(gen_num).join("digest.blake3")) {
            let digest = text.trim().to_owned();
            if is_blake3_hex(&digest) {
                return Some(digest);
            }
        }
        self.read_manifest(gen_num)
            .ok()
            .map(|manifest| manifest.digest)
            .filter(|digest| is_blake3_hex(digest))
    }

    /// Parses and validates `/cfg/r9/install-complete` against the on-disk
    /// configured generation's digest.  A missing, torn, gen-0000 or
    /// unbound marker reads as `None`.
    pub fn read_install_complete(&self) -> Option<InstallCompleteMarker> {
        let text = fs::read_to_string(self.install_complete_path()).ok()?;
        let marker = InstallCompleteMarker::parse(&text)?;
        if marker.generation_num == INSTALLER_GEN_NUM {
            return None;
        }
        let digest = self.generation_digest(marker.generation_num)?;
        (digest.eq_ignore_ascii_case(&marker.digest)).then_some(marker)
    }

    /// Writes `/cfg/r9/install-complete` bound to `gen_num`'s digest and
    /// manifest.  Only a configured generation (gen-0001+) can be marked.
    pub fn write_install_complete(
        &self,
        gen_num: u32,
    ) -> Result<InstallCompleteMarker, GenerationError> {
        if gen_num == INSTALLER_GEN_NUM {
            return Err(GenerationError::UnknownGeneration(format!("gen-{gen_num:04}")));
        }
        let manifest = self.read_manifest(gen_num)?;
        let digest = self.generation_digest(gen_num).ok_or_else(|| {
            GenerationError::Io(format!("gen-{gen_num:04} has no digest for install-complete"))
        })?;
        let marker = InstallCompleteMarker {
            generation: format!("gen-{gen_num:04}"),
            generation_num: gen_num,
            digest: digest.clone(),
        };
        if marker.digest != manifest.digest {
            return Err(GenerationError::Io(format!(
                "gen-{gen_num:04}: digest.blake3 {digest} does not match manifest {}",
                manifest.digest
            )));
        }
        rewrite_file(&self.install_complete_path(), marker.render().as_bytes())?;
        Ok(marker)
    }

    /// Records a completed install and refreshes the boot-menu default.
    /// Call after `write_current(gen_num)` on the install path.
    pub fn mark_install_complete(
        &self,
        gen_num: u32,
        max_generations: usize,
    ) -> Result<InstallCompleteMarker, GenerationError> {
        let marker = self.write_install_complete(gen_num)?;
        self.write_boot_menu(gen_num, max_generations)?;
        Ok(marker)
    }

    /// Keeps the marker and rollback menu default synchronized with
    /// `/cfg/r9/current` after install, switch or rollback.  The orchestrator
    /// (install/switch/rollback and the resident supervisor's `set_current`)
    /// must call this after moving `current`.
    pub fn refresh_boot_menu_for_current(
        &self,
        max_generations: usize,
    ) -> Result<(), GenerationError> {
        if let Some(current) = self.read_current()
            && current >= 1
            && self.read_manifest(current).is_ok()
        {
            self.write_install_complete(current)?;
            return self.write_boot_menu(current, max_generations);
        }
        self.refresh_boot_menu(max_generations)
    }

    /// Rewrites the menu using the validated marker (configured default) or
    /// gen-0000 (no valid marker) when the installer generation is present.
    pub fn refresh_boot_menu(&self, max_generations: usize) -> Result<(), GenerationError> {
        let default_gen = if let Some(marker) = self.read_install_complete() {
            marker.generation_num
        } else if self.installer_present() {
            INSTALLER_GEN_NUM
        } else if let Some(current) = self.read_current().filter(|number| *number >= 1) {
            current
        } else {
            self.list()
                .into_iter()
                .filter(|number| *number >= 1)
                .max()
                .ok_or_else(|| GenerationError::UnknownGeneration(INSTALLER_GEN_ID.to_owned()))?
        };
        self.write_boot_menu(default_gen, max_generations)
    }

    pub fn gen_path(&self, gen_num: u32) -> PathBuf {
        self.generations_dir().join(format!("gen-{gen_num:04}"))
    }

    /// All committed generation numbers, ascending.  Staging directories and
    /// unrelated names are ignored.
    pub fn list(&self) -> Vec<u32> {
        let mut nums = Vec::new();
        let Ok(entries) = fs::read_dir(self.generations_dir()) else {
            return nums;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(rest) = name.strip_prefix("gen-") else {
                continue;
            };
            if rest.len() == 4
                && rest.bytes().all(|byte| byte.is_ascii_digit())
                && let Ok(number) = rest.parse::<u32>()
            {
                nums.push(number);
            }
        }
        nums.sort_unstable();
        nums
    }

    pub fn read_manifest(&self, gen_num: u32) -> Result<Manifest, GenerationError> {
        let path = self.gen_path(gen_num).join("service.manifest");
        let text = fs::read_to_string(&path)
            .map_err(|e| GenerationError::Io(format!("{}: {e}", path.display())))?;
        parse_manifest(&text)
    }

    /// An empty or torn pointer (a crash inside `write_current`) reads as none.
    pub fn read_current(&self) -> Option<u32> {
        let raw = fs::read_to_string(self.current_path()).ok()?;
        gen_number(raw.trim())
    }

    pub fn write_current(&self, gen_num: u32) -> Result<(), GenerationError> {
        if !self.gen_path(gen_num).is_dir() {
            return Err(GenerationError::UnknownGeneration(format!("gen-{gen_num:04}")));
        }
        rewrite_file(&self.current_path(), format!("gen-{gen_num:04}\n").as_bytes())
    }

    /// The hooks `hooks.manifest` lists for `gen_num`, in the order the
    /// activation runs them.
    pub fn read_hooks(&self, gen_num: u32) -> Result<Vec<Hook>, GenerationError> {
        let path = self.gen_path(gen_num).join("hooks.manifest");
        let text = fs::read_to_string(&path)
            .map_err(|e| GenerationError::Io(format!("{}: {e}", path.display())))?;
        parse_hooks_manifest(&text)
    }

    pub fn info(&self) -> Vec<GenerationInfo> {
        let current = self.read_current();
        self.list()
            .into_iter()
            .filter_map(|gen_num| {
                let manifest = self.read_manifest(gen_num).ok()?;
                let dir = self.gen_path(gen_num);
                let package_count = fs::read_to_string(dir.join("pkgs.lock"))
                    .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
                    .unwrap_or(0);
                let initrd_digest = fs::read_to_string(dir.join("initrd.digest"))
                    .ok()
                    .map(|text| text.trim().to_owned())
                    .filter(|text| !text.is_empty());
                Some(GenerationInfo {
                    gen_num,
                    gen_id: format!("gen-{gen_num:04}"),
                    manifest,
                    current: current == Some(gen_num),
                    package_count,
                    initrd_digest,
                })
            })
            .collect()
    }

    /// Compiles `evaluated` into the next `gen-NNNN` directory and renames it
    /// into place atomically.  The current generation is never replaced.
    pub fn write_generation(
        &self,
        evaluated: &EvaluatedGeneration,
        update_boot_menu: bool,
        retention: usize,
    ) -> Result<CompiledGeneration, GenerationError> {
        let next = self.list().into_iter().max().unwrap_or(0) + 1;
        let compiled = self.write_generation_numbered(next, evaluated)?;
        if update_boot_menu && self.root.join("n/9fat").is_dir() {
            self.write_boot_menu(next, retention.max(1))?;
        }
        let mut protect: Vec<u32> = self.read_current().into_iter().collect();
        protect.push(next);
        self.prune(retention.max(1), &protect)?;
        Ok(compiled)
    }

    fn resolve_index_packages(
        &self,
        spec: &NodeSpec,
    ) -> Result<Option<ResolvedGenerationPackages>, GenerationError> {
        let index_path = match spec.pkg_index.as_deref() {
            Some(path) => Some(rooted_path(&self.root, path)),
            None => {
                let local = self.root.join("cfg/r9/pkgs.idx");
                if local.is_file() { Some(local) } else { None }
            }
        };
        let Some(index_path) = index_path else {
            return Ok(None);
        };
        let pubkey_hex = spec
            .pkg_index_pubkey
            .as_deref()
            .or(spec.authority.root_ca_pub.as_deref())
            .or(spec.join.root_ca_pub.as_deref())
            .ok_or_else(|| {
                GenerationError::PackageStore(
                    "package index requires system.pkgIndexPubkey, mesh.authority.rootCaPub or mesh.join.rootCaPub"
                        .to_owned(),
                )
            })?;
        let pubkey = decode_hex32(pubkey_hex).map_err(|e| {
            GenerationError::PackageStore(format!("package index public key: {e}"))
        })?;
        let text = fs::read_to_string(&index_path).map_err(|e| {
            GenerationError::PackageStore(format!("{}: {e}", index_path.display()))
        })?;
        let index = PkgIndex::parse_and_verify(&text, &pubkey)
            .map_err(|e| GenerationError::PackageStore(format!("{}: {e}", index_path.display())))?;
        let resolved = resolve_generation_packages(spec, &index)
            .map_err(|e| GenerationError::PackageStore(e.to_string()))?;
        Ok(Some(resolved))
    }

    /// Writes one explicitly numbered generation.  A staging directory is
    /// filled completely and then renamed, so a reader never sees a partial
    /// bundle.
    pub fn write_generation_numbered(
        &self,
        gen_num: u32,
        evaluated: &EvaluatedGeneration,
    ) -> Result<CompiledGeneration, GenerationError> {
        let gens_dir = self.generations_dir();
        fs::create_dir_all(&gens_dir)
            .map_err(|e| GenerationError::Io(format!("{}: {e}", gens_dir.display())))?;

        let packages = self.resolve_index_packages(&evaluated.spec)?;
        let previous_initrd = self
            .list()
            .into_iter()
            .filter(|number| *number != gen_num)
            .max()
            .and_then(|number| {
                fs::read_to_string(self.gen_path(number).join("initrd.digest")).ok()
            })
            .map(|text| text.trim().to_owned());
        let mut compiled =
            compile_units_with_packages(gen_num, evaluated, packages.as_ref())?;
        if let Some(digest) = &compiled.initrd_digest {
            compiled.initrd_rebuild_required =
                previous_initrd.as_deref() != Some(digest.as_str());
        }
        let final_dir = self.gen_path(gen_num);
        if final_dir.exists() {
            return Err(GenerationError::DuplicateGeneration(compiled.gen_id));
        }

        let staging = gens_dir.join(format!("{}.staging-{}", compiled.gen_id, std::process::id()));
        if staging.exists() {
            fs::remove_dir_all(&staging)
                .map_err(|e| GenerationError::Io(format!("{}: {e}", staging.display())))?;
        }
        fs::create_dir(&staging)
            .map_err(|e| GenerationError::Io(format!("{}: {e}", staging.display())))?;

        let write = |path: PathBuf, bytes: &[u8]| -> Result<(), GenerationError> {
            fs::write(&path, bytes)
                .map_err(|e| GenerationError::Io(format!("{}: {e}", path.display())))
        };
        write(staging.join("digest.blake3"), format!("{}\n", compiled.blake3_digest).as_bytes())?;
        write(staging.join("evaluated.nix"), evaluated.frozen_nix.as_bytes())?;
        if let Some(rootfs) = &evaluated.spec.rootfs_score {
            write(staging.join("rootfs.vac"), format!("{rootfs}\n").as_bytes())?;
        }

        let svc_dir = staging.join("svc");
        fs::create_dir(&svc_dir)
            .map_err(|e| GenerationError::Io(format!("{}: {e}", svc_dir.display())))?;
        for (name, contents) in &compiled.service_files {
            write(svc_dir.join(name), contents.as_bytes())?;
        }
        let hooks = compile_hooks(&evaluated.spec);
        for compiled in &hooks {
            let path = staging.join(compiled.hook.relative_path());
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| GenerationError::Io(format!("{}: {e}", parent.display())))?;
            }
            write(path, compiled.text.as_bytes())?;
        }
        let listed: Vec<Hook> = hooks.iter().map(|compiled| compiled.hook.clone()).collect();
        write(staging.join("hooks.manifest"), hooks_manifest(&listed).as_bytes())?;

        write(
            staging.join("service.manifest"),
            serialize_manifest(&compiled, &evaluated.spec).as_bytes(),
        )?;

        if let Some(packages) = &packages {
            write(staging.join("pkgs.lock"), packages.pkgs_lock_text().as_bytes())?;
            write(staging.join("gc-roots.scores"), packages.gc_roots.as_bytes())?;
            write(staging.join("pkg-manifest.txt"), packages.pkg_manifest.as_bytes())?;
            if let Some(digest) = &compiled.initrd_digest {
                write(staging.join("initrd.digest"), format!("{digest}\n").as_bytes())?;
            }
            let initrd_paq = build_initrd_paq(packages);
            if compiled.initrd_rebuild_required {
                write(staging.join("initrd.paq"), initrd_paq.as_bytes())?;
            }
            realize_package_tree(&self.root, &staging, packages, self.stub_blobs)?;
            if compiled.initrd_rebuild_required {
                let live_initrd = self.root.join("cfg/r9/initrd.paq");
                rewrite_file(&live_initrd, initrd_paq.as_bytes())?;
            }
        }

        rename_fresh(&staging, &final_dir).map_err(|e| {
            GenerationError::Io(format!(
                "rename {} -> {}: {e}",
                staging.display(),
                final_dir.display()
            ))
        })?;
        Ok(compiled)
    }

    /// Rewrites `9fat/plan9.ini` from every committed generation's manifest.
    /// gen-0000 is always retained; with no valid install-complete marker it
    /// is the default, and after install the validated marker-bound
    /// configured generation is the default.
    pub fn write_boot_menu(
        &self,
        default_gen: u32,
        max_generations: usize,
    ) -> Result<(), GenerationError> {
        let mut entries: Vec<BootEntry> = self
            .list()
            .into_iter()
            .filter_map(|gen_num| self.read_manifest(gen_num).ok())
            .map(|manifest| BootEntry::from_manifest(&manifest))
            .collect();
        if self.installer_present() && !entries.iter().any(|entry| entry.is_installer()) {
            let arch = entries
                .iter()
                .max_by_key(|entry| entry.gen_num)
                .map(|entry| entry.arch)
                .unwrap_or(Arch::X86_64);
            entries.push(BootEntry {
                gen_num: INSTALLER_GEN_NUM,
                sysname: "installer".to_owned(),
                arch,
                nvram: "ram-ephemeral".to_owned(),
                rootfs: None,
                kernel_params: vec![format!("{BOOT_UNLOCK_PARAM}ephemeral")],
            });
        }
        if entries.is_empty() {
            return Err(GenerationError::UnknownGeneration(format!("gen-{default_gen:04}")));
        }
        let installer_present = self.installer_present()
            || entries.iter().any(|entry| entry.is_installer());
        let marker = self.read_install_complete();
        let effective_default = if installer_present {
            match marker {
                Some(marker)
                    if entries.iter().any(|entry| entry.gen_num == marker.generation_num) =>
                {
                    marker.generation_num
                }
                Some(_) => default_gen,
                None => INSTALLER_GEN_NUM,
            }
        } else if let Some(marker) = marker {
            marker.generation_num
        } else {
            default_gen
        };
        if !entries.iter().any(|entry| entry.gen_num == effective_default) {
            return Err(GenerationError::UnknownGeneration(format!(
                "gen-{effective_default:04}"
            )));
        }
        let ini = synthesize_plan9_ini(&entries, effective_default, max_generations);
        rewrite_boot_menu(&self.plan9_ini_path(), ini.as_bytes())
    }

    /// Removes all but the newest `retention` generations, always keeping the
    /// protected set (the current generation at minimum).
    pub fn prune(
        &self,
        retention: usize,
        protect: &[u32],
    ) -> Result<Vec<u32>, GenerationError> {
        let mut nums = self.list();
        nums.sort_unstable_by(|a, b| b.cmp(a));
        let mut kept: BTreeSet<u32> = nums.iter().take(retention.max(1)).copied().collect();
        kept.extend(protect.iter().copied());
        kept.insert(INSTALLER_GEN_NUM);
        let mut removed = Vec::new();
        for gen_num in nums {
            if kept.contains(&gen_num) {
                continue;
            }
            let path = self.gen_path(gen_num);
            fs::remove_dir_all(&path)
                .map_err(|e| GenerationError::Io(format!("{}: {e}", path.display())))?;
            removed.push(gen_num);
        }
        Ok(removed)
    }

    /// Resolves `--to gen-NNNN` or the newest generation below the current one.
    pub fn rollback_target(&self, explicit: Option<&str>) -> Result<u32, GenerationError> {
        let current = self.read_current();
        let target = match explicit {
            Some(raw) => gen_number(raw.trim()).or_else(|| raw.trim().parse().ok()).ok_or_else(
                || GenerationError::UnknownGeneration(raw.trim().to_owned()),
            )?,
            None => self
                .list()
                .into_iter()
                .rev()
                .filter(|number| *number != INSTALLER_GEN_NUM)
                .find(|number| current.is_none_or(|current| *number < current))
                .ok_or(GenerationError::NoPreviousGeneration)?,
        };
        if target == INSTALLER_GEN_NUM || !self.gen_path(target).is_dir() {
            return Err(GenerationError::UnknownGeneration(format!("gen-{target:04}")));
        }
        if current == Some(target) {
            return Err(GenerationError::AlreadyCurrent(format!("gen-{target:04}")));
        }
        Ok(target)
    }
}

/// Rewrites `path` in place: Plan 9 wstat cannot rename onto an existing
/// name.  A same-or-longer rewrite is one write over the old bytes, so a
/// reader sees old or new contents; only a shrink truncates first.
pub fn rewrite_file(path: &Path, bytes: &[u8]) -> Result<(), GenerationError> {
    let io = |e: std::io::Error| GenerationError::Io(format!("{}: {e}", path.display()));
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| GenerationError::Io(format!("{}: {e}", parent.display())))?;
    let mut file =
        fs::OpenOptions::new().write(true).create(true).truncate(false).open(path).map_err(io)?;
    if file.metadata().map_err(io)?.len() > bytes.len() as u64 {
        file = fs::OpenOptions::new().write(true).truncate(true).open(path).map_err(io)?;
    }
    file.write_all(bytes).map_err(io)?;
    file.sync_all().map_err(io)
}

/// The recovery copy of the previous boot menu, kept 8.3 for 9fat.
pub fn boot_menu_backup_path(ini: &Path) -> PathBuf {
    ini.with_file_name("plan9.old")
}

/// Rewrites the boot menu with the previous one saved whole to `plan9.old`
/// first, so a crash mid-rewrite always leaves one complete menu on 9fat.
pub fn rewrite_boot_menu(ini: &Path, bytes: &[u8]) -> Result<(), GenerationError> {
    match fs::read(ini) {
        Ok(old) if old == bytes => return Ok(()),
        Ok(old) if !old.is_empty() => rewrite_file(&boot_menu_backup_path(ini), &old)?,
        _ => {}
    }
    rewrite_file(ini, bytes)
}

fn rooted_path(root: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        if root == Path::new("/") {
            path.to_path_buf()
        } else {
            root.join(path.to_string_lossy().trim_start_matches('/'))
        }
    } else {
        root.join(path)
    }
}

fn sw_bin_rel(objtype: &str, bin: &str) -> Option<String> {
    let replaced = bin.replace("<objtype>", objtype);
    let trimmed = replaced.trim_start_matches('/');
    if trimmed.is_empty()
        || trimmed.split('/').any(|component| {
            component.is_empty() || component == "." || component == ".."
        })
    {
        return None;
    }
    if trimmed.starts_with("bin/") {
        Some(format!("{objtype}/{trimmed}"))
    } else {
        Some(trimmed.to_owned())
    }
}

fn find_blob(root: &Path, score: &str) -> Option<PathBuf> {
    for dir in ["cfg/r9/pkgs-store", "cfg/r9/store", "n/venti"] {
        let candidate = root.join(dir).join(score);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn source_tree_guest_roots(packages: &ResolvedGenerationPackages) -> Vec<&'static str> {
    let mut paths: Vec<&'static str> = packages
        .source
        .iter()
        .filter_map(|package| source_tree_guest_path(&package.name))
        .collect();
    paths.sort_unstable();
    paths.dedup();
    let mut roots: Vec<&'static str> = Vec::new();
    for path in paths {
        let covered = roots.iter().any(|root| {
            path == *root
                || path.strip_prefix(*root).is_some_and(|rest| rest.starts_with('/'))
        });
        if !covered {
            roots.push(path);
        }
    }
    roots
}

/// One planned package binary write: a normalized destination under `sw/`
/// and the content identity that owns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedBin {
    pub rel_path: String,
    pub package: String,
    pub version: String,
    pub score_hex: String,
    pub bin: String,
}

/// Plans one write per normalized bin destination across initrd, system and
/// source layers.  A package repeated in more than one layer (or a catalog
/// alias sharing the same content score) is one write; two different scores
/// claiming one destination fail closed.
pub fn plan_package_bins(
    packages: &ResolvedGenerationPackages,
) -> Result<Vec<PlannedBin>, GenerationError> {
    let objtype = packages.arch.as_str();
    let mut seen: BTreeMap<String, PlannedBin> = BTreeMap::new();
    let mut planned = Vec::new();
    for package in packages.all_packages() {
        let score_hex = package.score_hex();
        for bin in &package.bins {
            let Some(rel) = sw_bin_rel(objtype, bin) else {
                return Err(GenerationError::PackageStore(format!(
                    "unsafe package bin path '{bin}'"
                )));
            };
            if let Some(existing) = seen.get(&rel) {
                if existing.score_hex == score_hex {
                    continue;
                }
                return Err(GenerationError::PackageStore(format!(
                    "conflicting package bin claims for sw/{rel} (bin {bin}): \
                     {} {} (score {}) and {} {} (score {})",
                    existing.package,
                    existing.version,
                    existing.score_hex,
                    package.name,
                    package.version,
                    score_hex
                )));
            }
            let write = PlannedBin {
                rel_path: rel.clone(),
                package: package.name.clone(),
                version: package.version.clone(),
                score_hex: score_hex.clone(),
                bin: bin.clone(),
            };
            seen.insert(rel, write.clone());
            planned.push(write);
        }
    }
    Ok(planned)
}

/// The bytes of a package's binary `bin`: its blob from the store, under
/// the package's score.  A blob the store does not hold is an error naming
/// the score, the package and the bin — a generation is not staged around
/// a placeholder — unless `stub_blobs` is a host test's allowance.
fn package_blob(
    root: &Path,
    package_name: &str,
    package_version: &str,
    score: &str,
    bin: &str,
    stub_blobs: bool,
) -> Result<Vec<u8>, GenerationError> {
    if let Some(candidate) = find_blob(root, score) {
        return fs::read(&candidate)
            .map_err(|e| GenerationError::Io(format!("{}: {e}", candidate.display())));
    }
    if !stub_blobs {
        return Err(GenerationError::PackageStore(format!(
            "no blob for {package_name} {package_version} bin {bin}: score {score} is in none of \
             cfg/r9/pkgs-store, cfg/r9/store, n/venti"
        )));
    }
    // The placeholder of a host test: the score pins the bytes.
    Ok(format!(
        "R9PKGBIN01\nscore={score}\nname={package_name}\nversion={package_version}\nbin={bin}\n"
    )
    .into_bytes())
}

fn source_tree_blob(
    root: &Path,
    package: &r9_pkgstore::ResolvedPackage,
    guest: &str,
    stub_blobs: bool,
) -> Result<Option<Vec<u8>>, GenerationError> {
    let score = package.score_hex();
    if let Some(candidate) = find_blob(root, &score) {
        let bytes = fs::read(&candidate)
            .map_err(|e| GenerationError::Io(format!("{}: {e}", candidate.display())))?;
        let actual = r9_pkgstore::blake3_hash(&bytes);
        if actual != package.venti_score {
            return Err(GenerationError::PackageStore(format!(
                "source tree blob for {} {} at {guest} has score {} but package pins {score}",
                package.name,
                package.version,
                hex_lower(&actual)
            )));
        }
        return Ok(Some(bytes));
    }
    if !stub_blobs {
        return Err(GenerationError::PackageStore(format!(
            "no blob for {} {} tree {guest}: score {score} is in none of \
             cfg/r9/pkgs-store, cfg/r9/store, n/venti",
            package.name, package.version
        )));
    }
    Ok(None)
}

fn create_tree_dir(path: &std::path::Path, mode: u32) -> std::io::Result<()> {
    #[cfg(target_os = "r9")]
    {
        use std::os::r9::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(mode & 0o777);
        builder.create(path)
    }
    #[cfg(not(target_os = "r9"))]
    {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir(path)?;
        #[cfg(unix)]
        fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o777))?;
        #[cfg(not(unix))]
        let _ = mode;
        Ok(())
    }
}

fn create_tree_dir_all(path: &std::path::Path, mode: u32) -> std::io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    if path.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "not a directory",
        ));
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        create_tree_dir_all(parent, mode)?;
    }
    create_tree_dir(path, mode)
}

fn write_tree_file(path: &std::path::Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    #[cfg(target_os = "r9")]
    {
        use std::io::Write;
        use std::os::r9::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode & 0o777)
            .open(path)?;
        file.write_all(bytes)
    }
    #[cfg(not(target_os = "r9"))]
    {
        fs::write(path, bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o777))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        Ok(())
    }
}

fn realize_source_tree(
    staging: &Path,
    package: &r9_pkgstore::ResolvedPackage,
    tree: &SourceTree,
    guest: &str,
) -> Result<(), GenerationError> {
    let base = staging.join(guest.trim_start_matches('/'));
    create_tree_dir_all(&base, 0o755)
        .map_err(|e| GenerationError::Io(format!("{}: {e}", base.display())))?;
    for entry in tree.entries() {
        let destination = base.join(&entry.path);
        match entry.kind {
            TreeKind::Dir => {
                if destination.exists() {
                    if !destination.is_dir() {
                        return Err(GenerationError::PackageStore(format!(
                            "source tree {} path {} conflicts with a file in the generation",
                            package.name, entry.path
                        )));
                    }
                } else {
                    create_tree_dir(&destination, entry.mode).map_err(|e| {
                        GenerationError::Io(format!("{}: {e}", destination.display()))
                    })?;
                }
            }
            TreeKind::File => {
                if destination.exists() {
                    return Err(GenerationError::PackageStore(format!(
                        "source tree {} path {} already exists in the generation",
                        package.name, entry.path
                    )));
                }
                if let Some(parent) = destination.parent() {
                    create_tree_dir_all(parent, 0o755)
                        .map_err(|e| GenerationError::Io(format!("{}: {e}", parent.display())))?;
                }
                write_tree_file(&destination, &entry.data, entry.mode).map_err(|e| {
                    GenerationError::Io(format!("{}: {e}", destination.display()))
                })?;
            }
        }
    }
    Ok(())
}

fn realize_source_tree_stub(
    staging: &Path,
    package: &r9_pkgstore::ResolvedPackage,
    guest: &str,
) -> Result<(), GenerationError> {
    let base = staging.join(guest.trim_start_matches('/'));
    create_tree_dir_all(&base, 0o755)
        .map_err(|e| GenerationError::Io(format!("{}: {e}", base.display())))?;
    let marker = format!(
        "R9PKGTREESTUB01\nscore={}\nname={}\nversion={}\npath={guest}\n",
        package.score_hex(),
        package.name,
        package.version
    );
    let path = base.join("R9PKGTREESTUB01");
    write_tree_file(&path, marker.as_bytes(), 0o644)
        .map_err(|e| GenerationError::Io(format!("{}: {e}", path.display())))
}

#[cfg(target_os = "r9")]
fn try_clone_package_bins(entries: &[(PathBuf, PathBuf)]) -> Result<bool, GenerationError> {
    use std::io::Write;

    let mut ctl = match fs::OpenOptions::new().write(true).open("/adm/ctl") {
        Ok(file) => file,
        Err(_) => return Ok(false),
    };
    for (index, (source, destination)) in entries.iter().enumerate() {
        let (Some(source), Some(destination)) = (source.to_str(), destination.to_str()) else {
            return Ok(false);
        };
        let line = format!("clone {source} {destination}\n");
        if let Err(error) = ctl.write_all(line.as_bytes()) {
            if index == 0 {
                return Ok(false);
            }
            return Err(GenerationError::Io(format!("clone {destination}: {error}")));
        }
    }
    ctl.write_all(b"clone-commit\n")
        .map_err(|error| GenerationError::Io(format!("clone-commit: {error}")))?;
    Ok(true)
}

fn write_package_bin(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(target_os = "r9")]
    {
        use std::io::Write;
        use std::os::r9::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(path)?;
        return file.write_all(bytes);
    }
    #[cfg(not(target_os = "r9"))]
    {
        use std::io::Write;
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        file.write_all(bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    }
}

fn realize_package_tree(
    root: &Path,
    staging: &Path,
    packages: &ResolvedGenerationPackages,
    stub_blobs: bool,
) -> Result<(), GenerationError> {
    let sw = staging.join("sw");
    let planned = plan_package_bins(packages)?;
    let mut parents = BTreeSet::new();
    for write in &planned {
        let destination = sw.join(&write.rel_path);
        if let Some(parent) = destination.parent()
            && parents.insert(parent.to_path_buf())
        {
            fs::create_dir_all(parent)
                .map_err(|e| GenerationError::Io(format!("{}: {e}", parent.display())))?;
        }
    }
    #[cfg(target_os = "r9")]
    let cloned = if stub_blobs {
        false
    } else {
        let mut pairs = Vec::with_capacity(planned.len());
        for write in &planned {
            let Some(source) = find_blob(root, &write.score_hex) else {
                return Err(GenerationError::PackageStore(format!(
                    "no blob for {} {} bin {}: score {} is in none of \
                     cfg/r9/pkgs-store, cfg/r9/store, n/venti",
                    write.package, write.version, write.bin, write.score_hex
                )));
            };
            let destination = sw.join(&write.rel_path);
            pairs.push((source, destination));
        }
        try_clone_package_bins(&pairs)?
    };
    #[cfg(not(target_os = "r9"))]
    let cloned = false;
    if !cloned {
        for write in &planned {
            let destination = sw.join(&write.rel_path);
            let bytes = package_blob(
                root,
                &write.package,
                &write.version,
                &write.score_hex,
                &write.bin,
                stub_blobs,
            )?;
            write_package_bin(&destination, &bytes)
                .map_err(|e| GenerationError::Io(format!("{}: {e}", destination.display())))?;
        }
    }
    for package in &packages.source {
        let guest = source_tree_guest_path(&package.name).ok_or_else(|| {
            GenerationError::PackageStore(format!(
                "no guest path mapped for source tree package {} {}",
                package.name, package.version
            ))
        })?;
        let score = package.score_hex();
        if package.tree_root != score {
            return Err(GenerationError::PackageStore(format!(
                "source tree {} {} tree_root {} does not match score {score}",
                package.name, package.version, package.tree_root
            )));
        }
        match source_tree_blob(root, package, guest, stub_blobs)? {
            Some(bytes) => {
                let tree = SourceTree::parse(&bytes).map_err(|e| {
                    GenerationError::PackageStore(format!(
                        "source tree {} {} at {guest}: {e}",
                        package.name, package.version
                    ))
                })?;
                realize_source_tree(staging, package, &tree, guest)?;
            }
            None => realize_source_tree_stub(staging, package, guest)?,
        }
        let mount = root.join(guest.trim_start_matches('/'));
        fs::create_dir_all(&mount)
            .map_err(|e| GenerationError::Io(format!("{}: {e}", mount.display())))?;
    }
    Ok(())
}

fn build_initrd_paq(packages: &ResolvedGenerationPackages) -> String {
    let mut out = format!("R9INITRD01\narch={}\n", packages.arch.as_str());
    for package in &packages.initrd {
        out.push_str(&format!(
            "pkg\t{}\t{}\t{}\t{}\n",
            package.name,
            package.version,
            package.score_hex(),
            package.bins.join(",")
        ));
    }
    out
}

/// A rename with Plan 9 wstat rules on every host: same directory, and the
/// new name must not exist.
pub fn rename_fresh(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    if from.parent() != to.parent() {
        return Err(Error::new(ErrorKind::InvalidInput, "rename across directories"));
    }
    if fs::symlink_metadata(to).is_ok() {
        return Err(Error::new(ErrorKind::AlreadyExists, "file already exists"));
    }
    fs::rename(from, to)
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

// ---- hooks: the rc a generation runs around its activation ----

/// rc lines run once the root is mounted and the generation is known.
pub const PHASE_PRE_ACTIVATION: &str = "boot.preActivationCommands";
/// Named rc scripts, by name, after the generation's binaries are bound and
/// its `svc` files applied, and before its units start.
pub const PHASE_ACTIVATION: &str = "system.activationScripts";
/// rc lines run after the generation's units have started.
pub const PHASE_POST_BOOT: &str = "boot.postBootCommands";

/// The phases in the order the activation runs them.
pub const HOOK_PHASES: [&str; 3] = [PHASE_PRE_ACTIVATION, PHASE_ACTIVATION, PHASE_POST_BOOT];

const HOOKS_MANIFEST_HEADER: &str = "R9HOOKS01";

/// One hook of a generation, as `hooks.manifest` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hook {
    /// The option that declared it: the phase.
    pub phase: &'static str,
    /// Its place among the generation's hooks, from 1.
    pub order: u32,
    /// A script's name; a list phase has none.
    pub name: Option<String>,
    /// Whether its failure stops the activation.
    pub continue_on_error: bool,
    /// BLAKE3 of the hook file's bytes.
    pub hash: String,
}

impl Hook {
    /// `<phase>/<name>`, or the phase alone: what a console line names it
    /// by, and what `system.activationContinueOnError` lists.
    pub fn id(&self) -> String {
        match &self.name {
            Some(name) => format!("{}/{}", self.phase, name),
            None => self.phase.to_owned(),
        }
    }

    /// The hook file, relative to the generation's directory.
    pub fn relative_path(&self) -> String {
        match &self.name {
            Some(name) => format!("hooks/{}/{}", self.phase, name),
            None => format!("hooks/{}", self.phase),
        }
    }
}

/// A hook with the text of its file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledHook {
    pub hook: Hook,
    pub text: String,
}

fn hook_lines(lines: &[String]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn script_text(script: &str) -> String {
    let mut text = script.to_owned();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

const NETWORK_HOOK_NAME: &str = "r9-network";

fn safe_rc_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':' | b'/' | b'%'))
}

fn ipv4_dotted_mask(prefix: u8) -> String {
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - u32::from(prefix)) };
    let bytes = mask.to_be_bytes();
    format!("{}.{}.{}.{}", bytes[0], bytes[1], bytes[2], bytes[3])
}

fn rc_script_quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for ch in text.chars() {
        if ch == '\'' {
            out.push('\'');
        }
        out.push(ch);
    }
    out.push('\'');
    out
}

fn parse_ipv4_cidr(entry: &str) -> Option<(String, String)> {
    let (addr, prefix) = entry.split_once('/')?;
    if !safe_rc_value(addr) || prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let bits: u8 = prefix.parse().ok()?;
    if bits > 32 {
        return None;
    }
    Some((addr.to_owned(), ipv4_dotted_mask(bits)))
}

fn network_hook(spec: &NodeSpec) -> Option<String> {
    if spec.interfaces.is_empty() {
        return None;
    }
    let mut lines = vec![
        "# Generated by Plan r9 r9-rebuild: declarative networking.interfaces".to_owned(),
        "if(! /bin/test -e /net/ipifc){".to_owned(),
        "    /bin/bind -a '#l' /net || echo -n".to_owned(),
        "    /bin/bind -a '#I' /net || echo -n".to_owned(),
        "    /bin/ipconfig loopback /dev/null || echo -n".to_owned(),
        "}".to_owned(),
    ];
    let host = spec.sysname.as_str();
    if !safe_rc_value(host) {
        lines.push("echo 'r9-network: invalid hostname'; exit 1".to_owned());
        return Some(format!("{}\n", lines.join("\n")));
    }
    for (name, iface) in &spec.interfaces {
        let Some(index) = name.strip_prefix("ether").and_then(|n| n.parse::<u8>().ok()) else {
            lines.push(format!(
                "echo 'r9-network: unsupported interface {}'",
                name.replace('\'', "")
            ));
            continue;
        };
        if index >= 4 || name.as_str() != format!("ether{index}") {
            lines.push(format!(
                "echo 'r9-network: unsupported interface {}'",
                name.replace('\'', "")
            ));
            continue;
        }
        let ipv6 = spec.ipv6_slaac && iface.ipv6_link_local;
        let mut ipv6_flag = String::new();
        if ipv6 {
            ipv6_flag.push_str(" -6");
        }
        let dev = format!("/net/{name}");
        match &iface.ipv4 {
            Ipv4Config::Mode(mode) if mode == "dhcp" => {
                lines.push(format!(
                    "/bin/ipconfig -L{ipv6_flag} -h {host} ether {dev} >/tmp/ipconfig-{name}.log >[2=1] &"
                ));
            }
            Ipv4Config::Mode(mode) if mode == "none" => {
                if ipv6 {
                    lines.push(format!(
                        "/bin/ipconfig -6 -h {host} ether {dev} || echo 'r9-network: {name} ipv6 failed'"
                    ));
                }
            }
            Ipv4Config::Mode(_) => {
                lines.push(format!(
                    "echo 'r9-network: invalid ipv4 mode for {name}'; exit 1"
                ));
            }
            Ipv4Config::Cidr { address, gateway } => {
                let entries: Vec<&str> = address
                    .split(|c: char| c.is_ascii_whitespace() || c == ',')
                    .filter(|part| !part.is_empty())
                    .collect();
                if gateway.as_deref().is_some_and(|g| !safe_rc_value(g)) {
                    lines.push(format!(
                        "echo 'r9-network: invalid ipv4 config for {name}'; exit 1"
                    ));
                    continue;
                }
                if entries.len() > 1 {
                    let parsed: Option<Vec<(String, String)>> =
                        entries.iter().map(|entry| parse_ipv4_cidr(entry)).collect();
                    let Some(parsed) = parsed else {
                        lines.push(format!(
                            "echo 'r9-network: invalid ipv4 config for {name}'; exit 1"
                        ));
                        continue;
                    };
                    lines.push("r9ifc=`{/bin/cat /net/ipifc/clone}".to_owned());
                    lines.push(format!(
                        "if(~ $r9ifc ''){{
    echo 'r9-network: {name} configure failed'
}}"
                    ));
                    lines.push("if not {".to_owned());
                    lines.push(format!(
                        "    /bin/echo bind ether {dev} > /net/ipifc/$r9ifc/ctl || echo 'r9-network: {name} configure failed'"
                    ));
                    for (addr, mask) in &parsed {
                        lines.push(format!(
                            "    /bin/echo add {} {} > /net/ipifc/$r9ifc/ctl || echo 'r9-network: {name} configure failed'",
                            rc_script_quote(addr),
                            rc_script_quote(mask)
                        ));
                    }
                    if ipv6 {
                        lines.push(format!(
                            "    /bin/echo ra6 recvra 1 > /net/ipifc/$r9ifc/ctl || echo 'r9-network: {name} ipv6 failed'"
                        ));
                    }
                    if let Some(gateway) = gateway {
                        lines.push(format!(
                            "    /bin/echo add 0.0.0.0 0.0.0.0 {} > /net/iproute || echo 'r9-network: {name} route failed'",
                            rc_script_quote(gateway)
                        ));
                    }
                    lines.push("}".to_owned());
                    continue;
                }
                let (addr, prefix) = match address.split_once('/') {
                    Some((addr, prefix)) => (addr, Some(prefix)),
                    None => (address.as_str(), None),
                };
                if !safe_rc_value(addr)
                    || prefix.is_some_and(|p| !p.is_empty() && !p.bytes().all(|b| b.is_ascii_digit()))
                {
                    lines.push(format!(
                        "echo 'r9-network: invalid ipv4 config for {name}'; exit 1"
                    ));
                    continue;
                }
                let mut command = format!("/bin/ipconfig");
                if ipv6 {
                    command.push_str(" -6");
                }
                if let Some(gateway) = gateway {
                    command.push_str(&format!(" -g {}", rc_script_quote(gateway)));
                }
                command.push_str(&format!(" -h {host} ether {dev} add {}", rc_script_quote(addr)));
                if let Some(prefix) = prefix {
                    if !prefix.is_empty() {
                        command.push_str(&format!(" {}", rc_script_quote(prefix)));
                    }
                }
                command.push_str(&format!(" || echo 'r9-network: {name} configure failed'"));
                lines.push(command);
            }
        }
    }
    Some(format!("{}\n", lines.join("\n")))
}

/// The generation's hooks in the order the activation runs them: the
/// pre-activation lines, the scripts by name, the post-boot lines.  A phase
/// with no text is no hook.
pub fn compile_hooks(spec: &NodeSpec) -> Vec<CompiledHook> {
    let hooks = &mut Vec::new();
    let mut push = |phase: &'static str, name: Option<String>, text: String| {
        let id = match &name {
            Some(name) => format!("{phase}/{name}"),
            None => phase.to_owned(),
        };
        let mut hasher = Blake3::new();
        hasher.update(text.as_bytes());
        hooks.push(CompiledHook {
            hook: Hook {
                phase,
                order: hooks.len() as u32 + 1,
                continue_on_error: spec.activation_continue_on_error.contains(&id),
                hash: hex_lower(&hasher.finalize()),
                name,
            },
            text,
        });
    };
    if !spec.boot_activation.pre_activation_commands.is_empty() {
        push(PHASE_PRE_ACTIVATION, None, hook_lines(&spec.boot_activation.pre_activation_commands));
    }
    let mut scripts = spec.activation_scripts.clone();
    if let Some(generated) = network_hook(spec) {
        scripts
            .entry(NETWORK_HOOK_NAME.to_owned())
            .and_modify(|existing| {
                existing.push('\n');
                existing.push_str(&generated);
            })
            .or_insert(generated);
    }
    for (name, script) in &scripts {
        push(PHASE_ACTIVATION, Some(name.clone()), script_text(script));
    }
    if !spec.boot_activation.post_boot_commands.is_empty() {
        push(PHASE_POST_BOOT, None, hook_lines(&spec.boot_activation.post_boot_commands));
    }
    hooks.clone()
}

/// `hooks.manifest`: one record a hook, in run order — the phase, the
/// order, the name (`-` for a list phase), whether its failure is
/// tolerated, and the BLAKE3 of its file.
pub fn hooks_manifest(hooks: &[Hook]) -> String {
    let mut out = format!("{HOOKS_MANIFEST_HEADER}\n");
    for hook in hooks {
        out.push_str(&format!(
            "hook\t{}\t{}\t{}\t{}\t{}\n",
            hook.phase,
            hook.order,
            hook.name.as_deref().unwrap_or("-"),
            u8::from(hook.continue_on_error),
            hook.hash
        ));
    }
    out
}

/// A script's name as `r9-nixcfg` admits it (`E_HOOK_NAME`).
fn is_hook_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name != "."
        && name != ".."
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b'.'
        })
}

fn hooks_manifest_error(line: usize, message: &str) -> GenerationError {
    GenerationError::HooksManifest { line, message: message.to_owned() }
}

/// Reads back what [`hooks_manifest`] wrote.  A record that is not well
/// formed, or a list out of run order, is refused: the manifest is what
/// `boot-activate` runs.
pub fn parse_hooks_manifest(text: &str) -> Result<Vec<Hook>, GenerationError> {
    let mut lines = text.split('\n');
    let header = lines.next().ok_or_else(|| hooks_manifest_error(1, "no header"))?;
    if header != HOOKS_MANIFEST_HEADER {
        return Err(hooks_manifest_error(1, &format!("want header {HOOKS_MANIFEST_HEADER}")));
    }
    let rest: Vec<&str> = lines.collect();
    let records = if rest.last() == Some(&"") { &rest[..rest.len() - 1] } else { &rest[..] };
    let mut hooks: Vec<Hook> = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let line = index + 2;
        let bad = |message: String| hooks_manifest_error(line, &message);
        let fields: Vec<&str> = record.split('\t').collect();
        if fields.len() != 6 {
            return Err(bad(format!("want 6 tab-separated fields, found {}", fields.len())));
        }
        if fields[0] != "hook" {
            return Err(bad(format!("unknown record '{}'", fields[0])));
        }
        let Some(&phase) = HOOK_PHASES.iter().find(|phase| **phase == fields[1]) else {
            return Err(bad(format!("unknown phase '{}'", fields[1])));
        };
        let order: u32 =
            fields[2].parse().map_err(|_| bad(format!("bad order '{}'", fields[2])))?;
        if order != index as u32 + 1 {
            return Err(bad(format!("order {order} is not {}", index + 1)));
        }
        let name = match (phase, fields[3]) {
            (PHASE_ACTIVATION, name) if is_hook_name(name) => Some(name.to_owned()),
            (PHASE_ACTIVATION, name) => return Err(bad(format!("bad script name '{name}'"))),
            (_, "-") => None,
            (_, name) => return Err(bad(format!("a list phase has no name, found '{name}'"))),
        };
        let continue_on_error = match fields[4] {
            "0" => false,
            "1" => true,
            other => return Err(bad(format!("continue is 0 or 1, found '{other}'"))),
        };
        if fields[5].len() != 64
            || !fields[5].bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(bad(format!("'{}' is not a BLAKE3 digest", fields[5])));
        }
        if let Some(last) = hooks.last() {
            let rank = |phase: &str| HOOK_PHASES.iter().position(|candidate| *candidate == phase);
            match rank(phase).cmp(&rank(last.phase)) {
                std::cmp::Ordering::Less => {
                    return Err(bad(format!("{} runs after {}", phase, last.phase)));
                }
                std::cmp::Ordering::Equal => match (&last.name, &name) {
                    (None, None) => {
                        return Err(bad(format!("{phase} is listed twice")));
                    }
                    (Some(last_name), Some(name)) if last_name.as_str() >= name.as_str() => {
                        return Err(bad(format!("'{name}' follows '{last_name}'")));
                    }
                    _ => {}
                },
                std::cmp::Ordering::Greater => {}
            }
        }
        hooks.push(Hook { phase, order, name, continue_on_error, hash: fields[5].to_owned() });
    }
    Ok(hooks)
}

#[cfg(test)]
mod desktop_tests {
    use super::*;
    use r9_desktop_config::{
        ColorRole, DesktopFile, DesktopSettings, LaunchMeta, RawDesktopSettings, decode, encode,
        validate,
    };
    use r9_nixcfg::{MemoryLoader, evaluate_node_config};

    fn evaluate(desktop: bool) -> EvaluatedGeneration {
        let mut loader = MemoryLoader::new();
        loader.insert(
            "/cfg/r9/configuration.nix",
            format!(
                r#"
                {{ ... }}:
                {{
                  networking = {{ sysname = "desk"; domain = "glenda.r9"; }};
                  mesh.authority = {{
                    enable = true;
                    mode = "standalone";
                    rootCaPub = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
                  }};
                  services.desktop.enable = {desktop};
                  services.desktop.autoLaunch = [ "acme" "stats" ];
                  system.stateVersion = "2026.12";
                }}
                "#
            ),
        );
        evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64").expect("valid config")
    }

    fn with_settings(raw: &RawDesktopSettings) -> EvaluatedGeneration {
        let mut evaluated = evaluate(true);
        evaluated.spec.services.desktop.settings = validate(raw).expect("valid settings");
        evaluated
    }

    fn customized() -> RawDesktopSettings {
        RawDesktopSettings {
            theme_preset: "dark".into(),
            background_image: Some("/lib/wall/shore.png".into()),
            theme_colors: [(ColorRole::Cursor, "#FFCA68".into())].into(),
            mouse_bindings: vec!["ctrl+right=button2".into()],
            shadow_enable: true,
            shadow_offset_x: -3,
            ..RawDesktopSettings::default()
        }
    }

    fn expected_file(evaluated: &EvaluatedGeneration) -> DesktopFile {
        let desktop = &evaluated.spec.services.desktop;
        DesktopFile {
            launch: LaunchMeta {
                vdbar: desktop.vdbar_enable,
                workspaces: desktop.local_workspaces,
                autolaunch: desktop.auto_launch.clone(),
                startup_windows: desktop.startup_windows.clone(),
            },
            settings: desktop.settings.clone(),
            legacy: false,
        }
    }

    fn rio(compiled: &CompiledGeneration) -> &UnitSpec {
        compiled.units.iter().find(|unit| unit.id == "rio").expect("rio unit")
    }

    #[test]
    fn desktop_cfg_is_the_v1_codec_encoding() {
        let evaluated = with_settings(&customized());
        let compiled = compile_units(7, &evaluated).unwrap();
        let bytes = compiled.service_files["desktop.cfg"].as_bytes();
        let file = expected_file(&evaluated);
        assert_eq!(bytes, encode(&file).unwrap().as_slice());
        assert!(bytes.starts_with(b"version=1\nvdbar=true\nworkspaces=4\nautolaunch=acme\n"));
        assert_eq!(decode(bytes).unwrap(), file);
        assert_eq!(rio(&compiled).args, ["-c", "/cfg/r9/generations/gen-0007/svc/desktop.cfg"]);
    }

    #[test]
    fn rio_hash_ignores_the_generation_number_at_every_width() {
        let evaluated = with_settings(&customized());
        for (a, b) in [(41, 42), (9_999, 10_000), (99_999, 1_000_000), (1, u32::MAX)] {
            let first = compile_units(a, &evaluated).unwrap();
            let second = compile_units(b, &evaluated).unwrap();
            assert_eq!(rio(&first).unit_hash, rio(&second).unit_hash, "gen {a} vs {b}");
            assert_eq!(first.service_files, second.service_files);
        }
    }

    #[test]
    fn foreign_generation_paths_are_masked_for_four_to_ten_digits() {
        let gen_dir = "/cfg/r9/generations/gen-9999";
        assert_eq!(
            normalize_generation_path("/cfg/r9/generations/gen-10000/x", gen_dir),
            normalize_generation_path("/cfg/r9/generations/gen-0042/x", gen_dir),
        );
        assert_eq!(
            normalize_generation_path("/cfg/r9/generations/gen-4294967295/x", gen_dir),
            "/cfg/r9/generations/gen-XXXX/x"
        );
        assert_eq!(
            normalize_generation_path("/cfg/r9/generations/gen-123/x", gen_dir),
            "/cfg/r9/generations/gen-123/x"
        );
        assert_eq!(
            normalize_generation_path("/cfg/r9/generations/gen-12345678901/x", gen_dir),
            "/cfg/r9/generations/gen-12345678901/x"
        );
    }

    #[test]
    fn every_sampled_customization_leaf_changes_payload_and_hash() {
        let base_raw = customized();
        let base = compile_units(3, &with_settings(&base_raw)).unwrap();
        let mutations: Vec<fn(&mut RawDesktopSettings)> = vec![
            |raw| raw.mouse_bindings = vec!["alt+left=button3".into()],
            |raw| raw.mouse_bindings.push("shift+right=cut".into()),
            |raw| {
                raw.theme_colors.insert(ColorRole::Cursor, "#FFCA69".into());
            },
            |raw| {
                raw.theme_colors.insert(ColorRole::FocusBorder, "#65D9BF".into());
            },
            |raw| raw.background_color = Some("#18252D".into()),
            |raw| raw.background_image = Some("/lib/wall/other.png".into()),
            |raw| raw.shadow_offset_x = 3,
            |raw| raw.theme_border_width = 3,
            |raw| raw.scroll_invert = true,
            |raw| raw.scroll_wheel_enable = false,
            |raw| raw.font_antialias = true,
        ];
        for (index, mutate) in mutations.into_iter().enumerate() {
            let mut raw = base_raw.clone();
            mutate(&mut raw);
            let changed = compile_units(3, &with_settings(&raw)).unwrap();
            assert_ne!(
                base.service_files["desktop.cfg"], changed.service_files["desktop.cfg"],
                "mutation {index} payload"
            );
            assert_ne!(rio(&base).unit_hash, rio(&changed).unit_hash, "mutation {index} hash");
        }
    }

    #[test]
    fn long_asset_paths_stay_out_of_argv() {
        let image = format!("/{}", "w".repeat(1023));
        let font = format!("/{}.font", "f".repeat(1018));
        assert_eq!((image.len(), font.len()), (1024, 1024));
        let mut raw = customized();
        raw.background_image = Some(image.clone());
        raw.font_source = "plan9".into();
        raw.font_path = Some(font.clone());
        let compiled = compile_units(4_000_000_000, &with_settings(&raw)).unwrap();
        let unit = rio(&compiled);
        assert_eq!(unit.args.len(), 2);
        assert!(unit.args.iter().all(|arg| arg.len() <= MAX_SAFE_ARGV_LEN));
        let text = &compiled.service_files["desktop.cfg"];
        assert!(text.contains(&format!("background.image={image}\n")));
        assert!(text.contains(&format!("shell.font.path={font}\n")));
    }

    #[test]
    fn disabled_desktop_emits_no_unit_and_no_file() {
        let mut evaluated = evaluate(false);
        evaluated.spec.services.desktop.settings = validate(&customized()).unwrap();
        let compiled = compile_units(5, &evaluated).unwrap();
        assert!(!compiled.units.iter().any(|unit| unit.id == "rio" || unit.id == "beacon.rio"));
        assert!(!compiled.service_files.contains_key("desktop.cfg"));
    }

    #[test]
    fn default_settings_encode_deterministically() {
        let evaluated = evaluate(true);
        assert_eq!(evaluated.spec.services.desktop.settings, DesktopSettings::default());
        let first = compile_units(8, &evaluated).unwrap();
        let second = compile_units(8, &evaluated).unwrap();
        assert_eq!(first.service_files, second.service_files);
        assert_eq!(first.units, second.units);
        assert_eq!(first.blake3_digest, second.blake3_digest);
        let decoded = decode(first.service_files["desktop.cfg"].as_bytes()).unwrap();
        assert_eq!(decoded, expected_file(&evaluated));
    }

    #[test]
    fn startup_windows_from_configuration_nix_reach_desktop_cfg() {
        let mut loader = MemoryLoader::new();
        loader.insert(
            "/cfg/r9/configuration.nix",
            r#"
            { ... }:
            {
              networking = { sysname = "raspi4b"; domain = "glenda.r9"; };
              mesh.authority = { enable = true; mode = "standalone"; };
              services.desktop = {
                enable = true;
                autoLaunch = [ "acme" ];
                startupWindows = [
                  { command = "acme"; x = "left+0"; y = "top+0"; width = "100%"; height = "full";
                    label = "acme"; workspace = 0; }
                  { command = "rc"; x = 0; y = 0; width = "50%"; height = "full-24";
                    label = "term"; workspace = 2; }
                  { command = "stats -l"; x = "right+0"; y = "bottom-0"; width = "30%";
                    height = "50%"; workspace = 0; }
                ];
              };
              system.stateVersion = "2026.12";
            }
            "#,
        );
        let evaluated =
            evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "aarch64")
                .expect("valid raspi4b-style config");
        assert_eq!(evaluated.spec.services.desktop.startup_windows.len(), 3);
        assert_eq!(evaluated.spec.services.desktop.startup_windows[1].label.as_deref(), Some("term"));
        let compiled = compile_units(12, &evaluated).unwrap();
        let cfg = &compiled.service_files["desktop.cfg"];
        let lines: Vec<&str> = cfg.lines().collect();
        assert_eq!(
            &lines[..7],
            [
                "version=1",
                "vdbar=true",
                "workspaces=4",
                "autolaunch=acme",
                "startupWindow=command=acme x=left+0 y=top+0 width=100%25 height=full label=acme workspace=0",
                "startupWindow=command=rc x=0 y=0 width=50%25 height=full-24 label=term workspace=2",
                "startupWindow=command=stats%20-l x=right+0 y=bottom-0 width=30%25 height=50%25 label= workspace=0",
            ]
        );
        assert!(lines[7].starts_with("background.fit="), "{cfg}");
        let decoded = decode(cfg.as_bytes()).expect("desktop.cfg decodes");
        assert_eq!(
            decoded.launch.startup_windows,
            evaluated.spec.services.desktop.startup_windows
        );
        assert_eq!(decoded, expected_file(&evaluated));
        assert_eq!(rio(&compiled).args, ["-c", "/cfg/r9/generations/gen-0012/svc/desktop.cfg"]);
    }
}

#[cfg(test)]
mod plan9_write_tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn scratch(tag: &str) -> GenerationRoot {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "r9-rebuild-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("cfg/r9/generations")).unwrap();
        GenerationRoot::new(dir)
    }

    fn fake_gen(gens: &GenerationRoot, n: u32) {
        fs::create_dir_all(gens.gen_path(n)).unwrap();
    }

    fn cfg_names(gens: &GenerationRoot) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(gens.root().join("cfg/r9"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn rename_fresh_refuses_an_existing_target_like_plan9_wstat() {
        let gens = scratch("rename");
        let dir = gens.root().join("cfg/r9");
        fs::write(dir.join("a"), "a").unwrap();
        fs::write(dir.join("b"), "b").unwrap();
        let err = rename_fresh(&dir.join("a"), &dir.join("b")).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(dir.join("b")).unwrap(), "b");
        let err = rename_fresh(&dir.join("a"), &dir.join("generations/a")).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        rename_fresh(&dir.join("a"), &dir.join("c")).unwrap();
        assert_eq!(fs::read_to_string(dir.join("c")).unwrap(), "a");
        let _ = fs::remove_dir_all(gens.root());
    }

    #[test]
    fn write_current_replaces_an_existing_pointer_without_siblings() {
        let gens = scratch("current");
        for n in 1..=3 {
            fake_gen(&gens, n);
        }
        for n in [1, 2, 3, 1] {
            gens.write_current(n).unwrap();
        }
        assert_eq!(fs::read(gens.current_path()).unwrap(), b"gen-0001\n");
        assert_eq!(gens.read_current(), Some(1));
        assert_eq!(cfg_names(&gens), ["current", "generations"]);
        let _ = fs::remove_dir_all(gens.root());
    }

    #[test]
    fn write_current_truncates_a_longer_hand_written_pointer() {
        let gens = scratch("shrink");
        fake_gen(&gens, 2);
        fs::write(gens.current_path(), "gen-10000\n\n# hand edited\n").unwrap();
        gens.write_current(2).unwrap();
        assert_eq!(fs::read(gens.current_path()).unwrap(), b"gen-0002\n");
        let _ = fs::remove_dir_all(gens.root());
    }

    #[test]
    fn torn_or_empty_pointer_reads_as_no_current() {
        let gens = scratch("torn");
        for torn in ["", "gen-", "gen-00x", "\n"] {
            fs::write(gens.current_path(), torn).unwrap();
            assert_eq!(gens.read_current(), None, "{torn:?}");
        }
        let _ = fs::remove_dir_all(gens.root());
    }

    #[cfg(unix)]
    #[test]
    fn write_current_rewrites_the_same_file_and_needs_no_directory_write() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let gens = scratch("inplace");
        fake_gen(&gens, 1);
        fake_gen(&gens, 2);
        gens.write_current(1).unwrap();
        let ino = fs::metadata(gens.current_path()).unwrap().ino();
        let dir = gens.root().join("cfg/r9");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let probe = dir.join("probe");
        let enforced = fs::write(&probe, "").is_err();
        let _ = fs::remove_file(&probe);
        let result = gens.write_current(2);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        if enforced {
            result.expect("an in-place rewrite needs no write permission on cfg/r9");
        }
        assert_eq!(fs::metadata(gens.current_path()).unwrap().ino(), ino);
        assert_eq!(gens.read_current(), Some(2));
        let _ = fs::remove_dir_all(gens.root());
    }

    #[test]
    fn boot_menu_rewrite_keeps_the_previous_menu_whole() {
        let gens = scratch("ini");
        let ini = gens.plan9_ini_path();
        let backup = boot_menu_backup_path(&ini);
        let first: &[u8] = b"[menu]\nmenuitem=gen0001 a long first menu\n";
        let second: &[u8] = b"[menu]\nmenuitem=gen0002\n";
        rewrite_boot_menu(&ini, first).unwrap();
        assert!(!backup.exists(), "no previous menu, no backup");
        rewrite_boot_menu(&ini, second).unwrap();
        assert_eq!(fs::read(&ini).unwrap(), second);
        assert_eq!(fs::read(&backup).unwrap(), first);
        rewrite_boot_menu(&ini, second).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), first, "an unchanged menu keeps the backup");
        rewrite_boot_menu(&ini, first).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), second);
        assert_eq!(fs::read_dir(ini.parent().unwrap()).unwrap().count(), 2);
        let _ = fs::remove_dir_all(gens.root());
    }
}
