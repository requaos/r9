#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

//! Plan r9 installer: one pure `WizardCore`, a `/dev/cons` TUI, and the
//! `r9-gpui` graphical wizard with automatic TUI fallback.  The binary only
//! synthesizes validated `.nix` files and delegates every system mutation to
//! `r9-rebuild`.

pub mod catalog;
pub mod gui;
pub mod installer_route;
pub mod layout_editor;
pub mod model;
pub mod net_bridge;
pub mod network;
pub mod preview;
pub mod remote_pkg;
pub mod secret;
pub mod tui;
pub mod widget;
pub mod wizard;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use r9_nixcfg::schema::EnrollmentMethod;
use r9_nixcfg::{NixValue, patch_nix_attr_lossless};

use model::{NetworkIntegration, PackageSource};
use wizard::{
    DEFAULT_STAGE_DIR, HardwareInventory, TopologyChoice, WizardCore, probe_system_hardware,
};

pub const USAGE: &str = "\
usage: inst [--tui|--gui|--non-interactive] [--dry-run] [--stage-dir <dir>]
            [--root <dir>] [--disk-device <device>] [--fossil-root <device>]
            [--sysname <name>] [--domain <domain>] [--topology 1a|1b|2]
            [--disk <index>|--diskless] [--arch <x86_64|aarch64|riscv64>]
            [--r9-rebuild <path>] [--yes]
            [--factory-reset --confirm-reset ERASE]
            [--package-source-dir <dir>|--package-index-url <url>]
            [--package-pubkey <64hex>] [--join-material-dir <dir>]
            [--join-bundle <path>] [--password-file <path>]
            [--user <name>] [--uid <n>] [--mesh-endpoint <ipv4>]
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstOptions {
    pub tui: bool,
    pub gui: bool,
    pub non_interactive: bool,
    pub dry_run: bool,
    pub stage_dir: String,
    pub root: String,
    pub disk_device: Option<String>,
    pub fossil_root: Option<String>,
    pub sysname: Option<String>,
    pub domain: Option<String>,
    pub topology: Option<TopologyChoice>,
    pub disk: Option<usize>,
    pub diskless: bool,
    pub arch: Option<String>,
    pub rebuild_bin: String,
    pub yes: bool,
    pub factory_reset: bool,
    pub confirm_reset: Option<String>,
    pub package_source_dir: Option<String>,
    pub package_index_url: Option<String>,
    pub package_pubkey: Option<String>,
    pub join_material_dir: Option<String>,
    pub join_bundle: Option<String>,
    pub password_file: Option<String>,
    pub user: Option<String>,
    pub uid: Option<String>,
    pub mesh_endpoint: Option<String>,
}

impl Default for InstOptions {
    fn default() -> Self {
        Self {
            tui: false,
            gui: false,
            non_interactive: false,
            dry_run: false,
            stage_dir: DEFAULT_STAGE_DIR.to_owned(),
            root: "/".to_owned(),
            disk_device: None,
            fossil_root: None,
            sysname: None,
            domain: None,
            topology: None,
            disk: None,
            diskless: false,
            arch: None,
            rebuild_bin: "/bin/r9-rebuild".to_owned(),
            yes: false,
            factory_reset: false,
            confirm_reset: None,
            package_source_dir: None,
            package_index_url: None,
            package_pubkey: None,
            join_material_dir: None,
            join_bundle: None,
            password_file: None,
            user: None,
            uid: None,
            mesh_endpoint: None,
        }
    }
}

impl InstOptions {
    fn rebuild_bin(&self) -> &str {
        &self.rebuild_bin
    }
}

pub fn parse_args(raw: &[String]) -> Result<InstOptions, String> {
    let mut options = InstOptions::default();
    let mut index = 0;
    while index < raw.len() {
        let flag = raw[index].clone();
        index += 1;
        let mut value = |name: &str| -> Result<String, String> {
            let value =
                raw.get(index).cloned().ok_or_else(|| format!("{name} requires a value"))?;
            index += 1;
            Ok(value)
        };
        match flag.as_str() {
            "--tui" => options.tui = true,
            "--gui" => options.gui = true,
            "--non-interactive" => options.non_interactive = true,
            "--dry-run" => options.dry_run = true,
            "--yes" => options.yes = true,
            "--factory-reset" => options.factory_reset = true,
            "--confirm-reset" => options.confirm_reset = Some(value("--confirm-reset")?),
            "--diskless" => options.diskless = true,
            "--stage-dir" => options.stage_dir = value("--stage-dir")?,
            "--root" => options.root = value("--root")?,
            "--disk-device" => options.disk_device = Some(value("--disk-device")?),
            "--fossil-root" => options.fossil_root = Some(value("--fossil-root")?),
            "--sysname" => options.sysname = Some(value("--sysname")?),
            "--domain" => options.domain = Some(value("--domain")?),
            "--package-source-dir" => options.package_source_dir = Some(value("--package-source-dir")?),
            "--package-index-url" => options.package_index_url = Some(value("--package-index-url")?),
            "--package-pubkey" => options.package_pubkey = Some(value("--package-pubkey")?),
            "--join-material-dir" => options.join_material_dir = Some(value("--join-material-dir")?),
            "--join-bundle" => options.join_bundle = Some(value("--join-bundle")?),
            "--password-file" => options.password_file = Some(value("--password-file")?),
            "--user" => options.user = Some(value("--user")?),
            "--uid" => {
                let uid = value("--uid")?;
                WizardCore::validate_uid(&uid).map_err(|_| format!("invalid --uid '{uid}'"))?;
                options.uid = Some(uid);
            }
            "--mesh-endpoint" => options.mesh_endpoint = Some(value("--mesh-endpoint")?),
            "--arch" => {
                let arch = value("--arch")?;
                if r9_nixcfg::schema::Arch::parse(&arch).is_none() {
                    return Err(format!("invalid --arch '{arch}'"));
                }
                options.arch = Some(arch);
            }
            "--topology" => {
                let topology = value("--topology")?;
                options.topology = Some(
                    TopologyChoice::parse(&topology)
                        .ok_or_else(|| format!("invalid --topology '{topology}'"))?,
                );
            }
            "--disk" => {
                let disk = value("--disk")?;
                options.disk =
                    Some(disk.parse::<usize>().map_err(|_| format!("invalid --disk '{disk}'"))?);
            }
            "--r9-rebuild" => options.rebuild_bin = value("--r9-rebuild")?,
            "--help" | "-h" => return Err(USAGE.to_owned()),
            other => return Err(format!("unrecognized argument '{other}'\n{USAGE}")),
        }
    }
    if options.factory_reset && options.confirm_reset.as_deref().map(str::trim) != Some("ERASE") {
        return Err("--factory-reset requires --confirm-reset ERASE".to_owned());
    }
    Ok(options)
}

fn read_installer_manifest_pkg_pubkey(root: &str) -> Option<String> {
    let base = Path::new(root);
    let path = base.join("cfg/r9/generations/gen-0000/installer.manifest");
    if let Ok(text) = fs::read_to_string(path)
        && let Some(value) = text.lines().find_map(|line| {
            line.strip_prefix("pkg_pubkey=")
                .map(|value| value.trim().to_owned())
                .filter(|value| value.len() == 64)
        })
    {
        return Some(value);
    }
    let config = fs::read_to_string(base.join("cfg/r9/configuration.nix")).ok()?;
    config.lines().find_map(|line| {
        if !line.contains("pkgIndexPubkey") {
            return None;
        }
        line.split('"')
            .find(|part| part.len() == 64 && part.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .map(str::to_owned)
    })
}

/// Applies CLI choices to a fresh core and returns it.
pub fn build_core(
    options: &InstOptions,
    mut inventory: HardwareInventory,
) -> Result<WizardCore, String> {
    if let Some(arch) = &options.arch {
        inventory.arch = arch.clone();
    }
    let mut core = WizardCore::new(inventory, options.stage_dir.clone());
    if let Some(topology) = options.topology {
        core.apply_topology_preset(topology);
    }
    if let Some(sysname) = &options.sysname {
        core.sysname = sysname.clone();
    }
    if let Some(domain) = &options.domain {
        core.domain = domain.clone();
    }
    if let Some(user) = &options.user {
        core.set_first_user_username(user)?;
    }
    if let Some(uid) = &options.uid {
        core.set_first_user_uid(uid)?;
    }
    if let Some(password_file) = &options.password_file {
        let password = fs::read_to_string(password_file)
            .map_err(|error| format!("password file {password_file}: {error}"))?;
        let password = password.trim_end_matches(['\r', '\n']);
        if password.is_empty() {
            return Err("password file is empty".to_owned());
        }
        core.set_first_user_password(password, password)?;
    }
    if let Some(bundle) = &options.join_bundle {
        core.select_join_bundle(bundle.clone());
    }
    if let Some(device) = &options.fossil_root {
        core.fossil_root_device = Some(device.clone());
        core.ephemeral_diskless = true;
        core.roles.venti = false;
        core.roles.fossil = false;
        core.roles.cpu = false;
    } else if options.diskless {
        core.ephemeral_diskless = true;
        core.roles.venti = false;
        core.roles.fossil = false;
    } else if let Some(disk) = options.disk {
        if disk >= core.hw.disks.len() {
            return Err(format!(
                "--disk {disk} is out of range; {} disk(s) probed",
                core.hw.disks.len()
            ));
        }
        core.selected_disk_idx = Some(disk);
        core.ephemeral_diskless = false;
    }
    let selected = installer_route::selected_generation_from_env(|key| std::env::var(key).ok());
    if installer_route::reentry_detected(Path::new(&options.root), selected.as_deref()) {
        core.mark_reentry();
    }
    if let Some(pubkey) = &options.package_pubkey {
        core.set_package_index_pubkey(Some(pubkey))?;
    } else if core.package_source.pubkey_hex.is_none()
        && let Some(pubkey) = read_installer_manifest_pkg_pubkey(&options.root)
    {
        core.set_package_index_pubkey(Some(&pubkey))?;
    }
    if let Some(url) = &options.package_index_url {
        let pubkey = core.package_source.pubkey_hex.clone();
        core.set_remote_package_source(url, None, pubkey.as_deref())?;
    }
    if options.factory_reset {
        let phrase = options.confirm_reset.clone().unwrap_or_default();
        if phrase.trim() != wizard::RESET_CONFIRM_PHRASE {
            return Err(format!(
                "--factory-reset requires --confirm-reset {}",
                wizard::RESET_CONFIRM_PHRASE
            ));
        }
        core.confirm_destructive_reset(true, &phrase)?;
    }
    core.user_customized_nix = false;
    core.regenerate_or_patch_nix();
    Ok(core)
}

fn mesh_endpoint(core: &WizardCore, options: &InstOptions) -> String {
    if let Some(endpoint) = &options.mesh_endpoint {
        return endpoint.clone();
    }
    for nic in &core.network.nics {
        for address in &nic.addresses {
            if let Some(ip) = address.split('/').next()
                && ip.parse::<std::net::Ipv4Addr>().is_ok()
            {
                return ip.to_owned();
            }
        }
    }
    if let Ok(detected) = meshsetup::detect_endpoint(
        &meshsetup::RootFs::new("/"),
        &meshsetup::NicChoice::Auto,
        None,
        meshsetup::DEFAULT_PORT,
    ) {
        return detected.address;
    }
    "127.0.0.1".to_owned()
}

fn patch_staged_root_ca(core: &mut WizardCore, path: &[&str], ca_pub: &str) -> Result<(), String> {
    let patched = patch_nix_attr_lossless(
        &core.config_nix_buf,
        path,
        &NixValue::Str(ca_pub.to_owned()),
    )
    .map_err(|error| format!("patch staged configuration {}: {error}", path.join(".")))?;
    core.config_nix_buf = patched;
    core.root_ca_pub_hex = Some(ca_pub.to_owned());
    fs::write(core.stage_dir.join("configuration.nix"), &core.config_nix_buf)
        .map_err(|error| format!("write staged configuration: {error}"))?;
    if core.revalidate_buffers().is_none() {
        return Err(format!(
            "staged configuration after root CA binding: {}",
            core.last_validation.clone().err().unwrap_or_default()
        ));
    }
    Ok(())
}

fn join_material_candidate(root: &Path, names: &[&str]) -> Option<PathBuf> {
    names.iter().map(|name| root.join(name)).find(|path| path.is_file())
}

fn read_join_bundle_and_qr(
    core: &WizardCore,
    options: &InstOptions,
) -> Result<(Vec<u8>, String), String> {
    let selected = core
        .join_bundle_path
        .clone()
        .ok_or("join flow requires an offline enrollment bundle and verification QR before apply")?;
    let material_dir = options.join_material_dir.as_deref().map(Path::new);
    let bundle_candidates = ["approved.r9join", "bundle.r9enrol", "enrollment.r9enrol"];
    let qr_candidates = ["approved.r9qr", "enrollment.qr", "qr"];
    let mut selected_qr = None;
    let mut selected_bundle = None;
    if selected.starts_with("r9enroll://") {
        selected_qr = Some(selected.clone());
    } else {
        let source = Path::new(&selected);
        let raw = fs::read(source).map_err(|error| format!("join bundle {selected}: {error}"))?;
        if raw.starts_with(b"R9ENROL\0") {
            selected_bundle = Some(raw);
        } else if let Ok(text) = std::str::from_utf8(&raw)
            && text.trim().starts_with("r9enroll://")
        {
            selected_qr = Some(text.trim().to_owned());
        } else {
            return Err(format!(
                "join bundle {selected}: expected a canonical R9ENROL file or r9enroll:// verification QR"
            ));
        }
    }
    if let Some(root) = material_dir {
        if selected_bundle.is_none()
            && let Some(path) = join_material_candidate(root, &bundle_candidates)
        {
            selected_bundle = Some(fs::read(&path).map_err(|error| {
                format!("join material {}: {error}", path.display())
            })?);
        }
        if selected_qr.is_none()
            && let Some(path) = join_material_candidate(root, &qr_candidates)
        {
            selected_qr = Some(
                fs::read_to_string(&path)
                    .map_err(|error| format!("join material {}: {error}", path.display()))?
                    .trim()
                    .to_owned(),
            );
        }
    }
    if selected_qr.is_none() && selected_bundle.is_some() {
        let source = Path::new(&selected);
        for candidate in [
            source.with_extension("r9qr"),
            source.with_extension("qr"),
            PathBuf::from(format!("{selected}.qr")),
        ] {
            if candidate.is_file() {
                selected_qr = Some(
                    fs::read_to_string(&candidate)
                        .map_err(|error| format!("{}: {error}", candidate.display()))?
                        .trim()
                        .to_owned(),
                );
                break;
            }
        }
    }
    let bundle = selected_bundle
        .ok_or("join flow requires the exact canonical R9ENROL offline bundle file")?;
    let qr = selected_qr
        .ok_or("join flow requires the separate r9enroll:// verification QR")?;
    Ok((bundle, qr))
}

fn stage_mesh_identity(
    core: &mut WizardCore,
    options: &InstOptions,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    if core.topology == TopologyChoice::JoinExistingDomain || !core.generates_ca() {
        let (bundle, qr_uri) = read_join_bundle_and_qr(core, options)?;
        let material = meshsetup::parse_offline_invite(&qr_uri, &bundle)?;
        if material.domain != core.domain {
            return Err(format!(
                "join bundle domain '{}' does not match configured domain '{}'",
                material.domain, core.domain
            ));
        }
        if core.join_method == EnrollmentMethod::OfflineBundle {
            let dest = core.stage_dir.join("approved.r9join");
            fs::write(&dest, &bundle)
                .map_err(|error| format!("stage join bundle {}: {error}", dest.display()))?;
            let qr_dest = core.stage_dir.join("approved.r9qr");
            fs::write(&qr_dest, qr_uri.as_bytes())
                .map_err(|error| format!("stage join QR {}: {error}", qr_dest.display()))?;
        }
        if let Some(material_dir) = &options.join_material_dir {
            let root = Path::new(material_dir);
            let read = |name: &str| -> Result<Vec<u8>, String> {
                fs::read(root.join(name))
                    .map_err(|error| format!("join material {}/{name}: {error}", root.display()))
            };
            let server_credential = read("server.cred")?;
            let crl_path = root.join("revoked.roar");
            let crl = read("revoked.roar")?;
            let crl_published_unix = fs::metadata(&crl_path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs())
                .unwrap_or(0);
            let read_hex32 = |name: &str| -> Result<[u8; 32], String> {
                let raw = read(name)?;
                let text = std::str::from_utf8(&raw)
                    .map_err(|_| format!("join material {name}: not UTF-8 hex"))?;
                let text = text.trim();
                if text.len() != 64
                    || !text.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return Err(format!("join material {name}: expected 64 hex digits"));
                }
                hex_decode_32(text)
            };
            let server_x25519 = read_hex32("server.x25519")?;
            let server_ed25519 = root
                .join("server.ed25519")
                .is_file()
                .then(|| read_hex32("server.ed25519"))
                .transpose()?;
            let psk = if root.join("dom.psk").is_file() {
                read_hex32("dom.psk")?
            } else {
                read_hex32("psk")?
            };
            let client_x25519 = if root.join("client.x25519").is_file() {
                Some(read_hex32("client.x25519")?)
            } else {
                None
            };
            let client_sign = if root.join("client.ed25519").is_file() {
                Some(read_hex32("client.ed25519")?)
            } else {
                None
            };
            let password = core
                .secrets
                .user_password()
                .map(|secret| secret.expose_secret().as_bytes().to_vec())
                .ok_or("join flow requires the first-user password")?;
            let params = meshsetup::JoinParams {
                domain: material.domain.clone(),
                root_issuer: material.root_issuer,
                ca_kid: material.root_kid,
                ca_pub: material.root_ed25519_pub,
                psk,
                crl,
                crl_published_unix,
                users: read("users")?,
                users_sig: read("users.sig")?,
                server_x25519,
                server_ed25519,
                server_credential,
                client_credential: None,
                client_x25519,
                client_sign,
                endpoint: options
                    .mesh_endpoint
                    .clone()
                    .unwrap_or_else(|| "127.0.0.1".to_owned()),
                port: meshsetup::DEFAULT_PORT,
                nic: None,
                offline_bundle: Some(bundle.clone()),
                qr_uri: Some(qr_uri.clone()),
                expected_sas: Some(material.sas_digits),
                required_groups: material.groups.clone(),
                first_user: Some(core.first_user.username.clone()),
                first_password: password,
            };
            meshsetup::join_domain(
                &core.stage_dir,
                &params,
                &mut meshsetup::OsRandom,
                meshsetup::now_unix(),
            )?;
            lines.push(format!("staged joined mesh identity domain={}", core.domain));
        }
        patch_staged_root_ca(core, &["mesh", "join", "rootCaPub"], &hex_32(&material.root_ed25519_pub))?;
        return Ok(());
    }

    let password = core
        .secrets
        .user_password()
        .map(|secret| secret.expose_secret().as_bytes().to_vec())
        .ok_or("first-user password has not been set")?;
    let endpoint = mesh_endpoint(core, options);
    let params = meshsetup::CreateParams {
        domain: core.domain.clone(),
        endpoint,
        port: meshsetup::DEFAULT_PORT,
        nic: None,
        first_user: core.first_user.username.clone(),
        first_uid: core
            .first_user
            .uid
            .parse::<u64>()
            .map_err(|_| format!("invalid first-user uid '{}'", core.first_user.uid))?,
        first_groups: meshsetup::default_user_groups(),
        first_password: password,
        kid: meshsetup::DEFAULT_KID,
        epoch: meshsetup::DEFAULT_EPOCH,
    };
    let report = meshsetup::create_domain(
        &core.stage_dir,
        &params,
        &mut meshsetup::OsRandom,
        meshsetup::now_unix(),
    )?;
    lines.push(format!(
        "staged mesh authority domain={} first_user={} uid={}",
        report.domain, report.first_user, report.first_uid
    ));
    patch_staged_root_ca(core, &["mesh", "authority", "rootCaPub"], &report.ca_pub)?;
    Ok(())
}

fn hex_decode_32(text: &str) -> Result<[u8; 32], String> {
    let mut out = [0u8; 32];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
            .map_err(|_| "invalid hex".to_owned())?;
    }
    Ok(out)
}

fn hex_32(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Refuse to repartition the card the installer booted from.  The boot
/// device is a partition name (`#S/sdF0/fossil`); the unit is its second
/// component (`sdF0`).  Any target path naming that unit is the boot card.
fn same_card_boot_conflict(boot: Option<&str>, disk: Option<&str>) -> Option<String> {
    let boot = boot?;
    let disk = disk?;
    let unit = boot.strip_prefix("#S/").and_then(|rest| rest.split('/').next())?;
    if !unit.is_empty() && disk.contains(unit) {
        Some(format!(
            "same-card install: refusing to repartition boot media {disk} (root is {boot}); MBR/FAT and gen-0000 are preserved in place"
        ))
    } else {
        None
    }
}

pub(crate) fn run_factory_reset_apply(
    core: &mut WizardCore,
    options: &InstOptions,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    if !core.factory_reset_authorized() {
        return Err(
            "factory reset requires explicit destructive confirmation (checkbox and ERASE on gen-0000 re-entry)"
                .to_owned(),
        );
    }
    let staged = core.validate_and_stage()?;
    let evaluated = core.validate_layer2_nixcfg()?;
    let remote_url = options.package_index_url.clone().or_else(|| match &core.package_source.source {
        PackageSource::RemoteSignedIndex { endpoint } => Some(endpoint.clone()),
        PackageSource::LocalCatalog => None,
    });
    let mut network = net_bridge::LiveNetworkIntegration::new();
    network.package_source_url = remote_url.clone();
    if !core.network.nics.is_empty() {
        if let Err(error) = core.apply_network(&mut network) {
            if remote_url.is_some() {
                return Err(format!("network configuration failed: {error}"));
            }
            lines.push(format!("warning: network configuration: {error}"));
        }
        let connectivity = match core.check_connectivity(&mut network) {
            Ok(connectivity) => Some(connectivity),
            Err(error) if remote_url.is_some() => {
                return Err(format!("network connectivity check failed: {error}"));
            }
            Err(error) => {
                lines.push(format!("warning: network connectivity: {error}"));
                None
            }
        };
        if let Some(connectivity) = connectivity {
            lines.push(format!("network connectivity: {}", connectivity.summary()));
            if remote_url.is_some() && !connectivity.package_source_reachable {
                return Err(
                    "remote package source is unreachable; refusing to erase before packages are verified"
                        .to_owned(),
                );
            }
        }
    }
    let pubkey = options
        .package_pubkey
        .clone()
        .or_else(|| core.package_source.pubkey_hex.clone())
        .or_else(|| read_installer_manifest_pkg_pubkey(&options.root))
        .ok_or(
            "package index trust root is required (system.pkgIndexPubkey, --package-pubkey, or installer manifest)",
        )?;
    let source = if let Some(url) = &options.package_index_url {
        remote_pkg::PackageSource::remote(url.clone())
    } else if let PackageSource::RemoteSignedIndex { endpoint } = &core.package_source.source {
        remote_pkg::PackageSource::remote(endpoint.clone())
    } else {
        let dir = options
            .package_source_dir
            .clone()
            .unwrap_or_else(|| "/cfg/r9".to_owned());
        remote_pkg::PackageSource::local(dir)
    };
    let package_report = remote_pkg::stage_packages(
        source,
        &pubkey,
        &evaluated.spec,
        &core.stage_dir,
    )
    .map_err(|error| format!("pre-erasure package staging failed: {error}"))?;
    let verified = remote_pkg::verify_staged_packages(
        &core.stage_dir,
        &evaluated.spec,
        Some(&pubkey),
    )
    .map_err(|error| format!("pre-erasure package verification failed: {error}"))?;
    lines.push(format!(
        "staged packages selected={} blobs={} downloaded={} cached={} verified={}",
        package_report.packages.len(),
        verified.blobs,
        package_report.downloaded.len(),
        package_report.cached.len(),
        verified.bytes_verified
    ));

    stage_mesh_identity(core, options, lines)?;
    network.seal_secrets(&core.network, &core.secrets, &core.stage_dir)?;
    if !core.secrets_absent_from_nix() {
        return Err("a secret value appears in the staged Nix configuration".to_owned());
    }
    let digest = core
        .revalidate_buffers()
        .map(|generation| generation.generation_blake3)
        .unwrap_or(staged.digest.clone());
    let disk = options
        .disk_device
        .clone()
        .or_else(|| core.active_disk().map(|disk| disk.dev_dir.clone()));
    if let Some(error) = same_card_boot_conflict(
        core.same_card_root_device.as_deref(),
        disk.as_deref(),
    ) {
        return Err(error);
    }
    let argv = core.factory_reset_argv_for_target(options.rebuild_bin(), &options.root, disk.as_deref())?;
    lines.push(format!("invoking {} factory-reset", options.rebuild_bin()));
    let status = Command::new(&argv[0])
        .args(&argv[1..])
        .status()
        .map_err(|error| format!("spawn {}: {error}", argv[0]))?;
    if !status.success() {
        return Err(format!("{} factory-reset exited with {status:?}", options.rebuild_bin()));
    }
    lines.push(format!("installed generation {digest}"));
    Ok(())
}

fn run_live_tui(
    core: &mut WizardCore,
    console: &mut tui::FileConsole,
) -> Result<tui::TuiOutcome, String> {
    let mut options = tui::TuiOptions::default().with_reentry(core.is_reentry());
    options.network_integration =
        Some(Box::new(net_bridge::LiveNetworkIntegration::new()));
    tui::run_tui_with_options(core, console, options)
}

/// Runs the installer with an explicit inventory (host tests use this).
pub fn run_with(
    options: &InstOptions,
    inventory: HardwareInventory,
) -> Result<Vec<String>, String> {
    let mut core = build_core(options, inventory)?;
    let mut lines = Vec::new();

    if options.tui {
        let _raw = tui::enter_raw_console();
        let mut console = tui::FileConsole::open()?;
        match run_live_tui(&mut core, &mut console)? {
            tui::TuiOutcome::Quit => return Ok(vec!["aborted: installer quit".to_owned()]),
            tui::TuiOutcome::Committed => {}
        }
    } else if options.gui {
        if gui::display_available() {
            let mut applied_lines = Vec::new();
            let mut gui_applied = false;
            let outcome = gui::run_gui_with_apply(&mut core, |core| {
                if options.dry_run {
                    return Ok(());
                }
                let mut local = Vec::new();
                run_factory_reset_apply(core, options, &mut local)?;
                applied_lines = local;
                Ok(())
            })?;
            match outcome {
                gui::GuiOutcome::Quit => return Ok(vec!["aborted: installer quit".to_owned()]),
                gui::GuiOutcome::Committed => {
                    if !options.dry_run {
                        gui_applied = true;
                        lines.extend(applied_lines);
                    }
                }
            }
            if gui_applied {
                return Ok(lines);
            }
        } else {
            lines.push(gui::GUI_UNAVAILABLE.to_owned());
            let _raw = tui::enter_raw_console();
            let mut console = tui::FileConsole::open()?;
            match run_live_tui(&mut core, &mut console)? {
                tui::TuiOutcome::Quit => return Ok(vec!["aborted: installer quit".to_owned()]),
                tui::TuiOutcome::Committed => {}
            }
        }
    }

    if options.dry_run {
        let generation = core.write_stage_files()?;
        lines.push(format!(
            "OK sysname={} arch={} digest={} stage={}",
            core.sysname,
            core.hw.arch,
            generation.generation_blake3,
            core.stage_dir.display()
        ));
        for warning in core.role_warnings() {
            lines.push(format!("warning: {warning}"));
        }
        lines.push(format!(
            "dry-run: staged {} and {}; r9-rebuild not invoked",
            core.stage_dir.join("hardware.nix").display(),
            core.stage_dir.join("configuration.nix").display()
        ));
        return Ok(lines);
    }

    if options.factory_reset || core.factory_reset_authorized() {
        run_factory_reset_apply(&mut core, options, &mut lines)?;
        return Ok(lines);
    }

    let generation = core.write_stage_files()?;
    lines.push(format!(
        "OK sysname={} arch={} digest={} stage={}",
        core.sysname,
        core.hw.arch,
        generation.generation_blake3,
        core.stage_dir.display()
    ));
    for warning in core.role_warnings() {
        lines.push(format!("warning: {warning}"));
    }

    if !options.yes {
        return Err("refusing to install without --yes".to_owned());
    }
    let argv = core.install_argv_for_root(&options.rebuild_bin, &options.root)?;
    lines.push(format!("invoking {} install", options.rebuild_bin));
    let status = Command::new(&argv[0])
        .args(&argv[1..])
        .status()
        .map_err(|e| format!("spawn {}: {e}", argv[0]))?;
    if !status.success() {
        return Err(format!("{} install exited with {status:?}", options.rebuild_bin));
    }
    lines.push(format!("installed generation {}", generation.generation_blake3));
    Ok(lines)
}

/// The binary's entry point.
pub fn run(raw: &[String]) -> Result<Vec<String>, String> {
    let options = parse_args(raw)?;
    run_with(&options, probe_system_hardware())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_card_boot_refuses_to_repartition_the_boot_card() {
        assert!(same_card_boot_conflict(
            Some("#S/sdF0/fossil"),
            Some("/dev/sdF0"),
        )
        .is_some());
        assert!(same_card_boot_conflict(
            Some("#S/sdF0/fossil"),
            Some("/dev/sdF0/data"),
        )
        .is_some());
        assert!(same_card_boot_conflict(
            Some("#S/sdF0/fossil"),
            Some("/dev/sdC0"),
        )
        .is_none());
        assert!(same_card_boot_conflict(Some("#S/sdF0/fossil"), None).is_none());
        assert!(same_card_boot_conflict(None, Some("/dev/sdF0")).is_none());
    }

    #[test]
    fn defaults_target_the_documented_stage_dir() {
        let options = parse_args(&[]).unwrap();
        assert_eq!(options.stage_dir, "/tmp/inst-stage");
        assert_eq!(options.rebuild_bin, "/bin/r9-rebuild");
        assert!(!options.dry_run);
    }

    #[test]
    fn join_staging_consumes_canonical_bundle_qr_and_material_without_local_ca() {
        use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!(
            "r9-inst-join-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let authority = base.join("authority");
        let stage = base.join("stage");
        let material_dir = base.join("material");
        fs::create_dir_all(&authority).unwrap();
        fs::create_dir_all(&stage).unwrap();
        fs::create_dir_all(&material_dir).unwrap();
        let mut random = meshsetup::OsRandom;
        let mut create_params = meshsetup::CreateParams::default();
        create_params.endpoint = "10.0.0.24".to_string();
        create_params.first_password = b"join-pass".to_vec();
        let created = meshsetup::create_domain(
            &authority,
            &create_params,
            &mut random,
            meshsetup::now_unix(),
        )
        .unwrap();
        let client_seed = [0x55u8; 32];
        let client_pub = X25519.pubkey_from_secret(&client_seed);
        let beacon_seed = [0x56u8; 32];
        let inv = meshsetup::invite_client(
            &authority,
            None,
            &meshsetup::InviteParams {
                client_name: "inst-client".to_string(),
                public_key: client_pub,
                beacon_signing_public_key: Some(DalekEd25519.pubkey_from_seed(&beacon_seed)),
                user: None,
                uid: None,
                groups: None,
            },
            meshsetup::now_unix(),
        )
        .unwrap();
        let bundle_path = base.join("approved.r9join");
        fs::write(&bundle_path, &inv.bundle).unwrap();
        fs::write(base.join("approved.r9qr"), inv.qr_uri.as_bytes()).unwrap();
        let authority_dir = authority.join("adm/mesh/glenda.r9");
        let state = fs::read_to_string(authority_dir.join("state")).unwrap();
        let server_node = state
            .lines()
            .find_map(|line| line.strip_prefix("server_node=").map(str::to_string))
            .unwrap();
        fs::copy(
            authority_dir.join("peers").join(format!("{server_node}.cred")),
            material_dir.join("server.cred"),
        )
        .unwrap();
        for name in ["server.x25519", "server.ed25519", "dom.psk"] {
            fs::copy(authority_dir.join(name), material_dir.join(name)).unwrap();
        }
        for name in ["revoked.roar", "users", "users.sig"] {
            fs::copy(authority_dir.join(name), material_dir.join(name)).unwrap();
        }
        fs::write(material_dir.join("client.x25519"), format!("{}\n", hex_32(&client_seed))).unwrap();
        fs::write(material_dir.join("client.ed25519"), format!("{}\n", hex_32(&beacon_seed))).unwrap();
        let mut core =
            WizardCore::new(HardwareInventory::default(), stage.to_str().unwrap());
        core.topology = TopologyChoice::JoinExistingDomain;
        core.domain = created.domain.clone();
        core.join_bundle_path = Some(bundle_path.to_string_lossy().into_owned());
        core.join_method = EnrollmentMethod::OfflineBundle;
        core.set_first_user_username("glenda").unwrap();
        core.set_first_user_password("join-pass", "join-pass").unwrap();
        let options = InstOptions {
            stage_dir: stage.to_string_lossy().into_owned(),
            join_material_dir: Some(material_dir.to_string_lossy().into_owned()),
            mesh_endpoint: Some("10.0.0.24".to_owned()),
            ..InstOptions::default()
        };
        let mut lines = Vec::new();
        stage_mesh_identity(&mut core, &options, &mut lines).unwrap();
        assert!(lines.iter().any(|line| line.contains("staged joined mesh identity")), "{lines:?}");
        let joined_dir = stage.join("adm/mesh/glenda.r9");
        assert!(joined_dir.join("state").is_file());
        assert!(!joined_dir.join("ca.key").exists());
        assert!(stage.join("usr/glenda/lib/mesh.vault").is_file());
        assert_eq!(fs::read(stage.join("approved.r9join")).unwrap(), inv.bundle);
        assert_eq!(
            fs::read_to_string(stage.join("approved.r9qr")).unwrap(),
            inv.qr_uri
        );
        assert_eq!(
            fs::metadata(joined_dir.join("dom.psk")).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Legacy enrollment URIs are rejected before staging.
        let bad_qr = inv.qr_uri.replacen("r9enroll://", "r9enroll://v1/", 1);
        assert!(meshsetup::parse_offline_invite(&bad_qr, &inv.bundle).is_err());
        let _ = fs::remove_dir_all(&base);
    }
}
