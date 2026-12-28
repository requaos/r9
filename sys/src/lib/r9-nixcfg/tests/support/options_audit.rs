#![allow(dead_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use r9_nixcfg::schema::{DefaultRule, LeafType, OPTION_ROOT, OptionKind, OptionNode};
use rnix::ast::{self, Attr, Entry, Expr, HasEntry, InterpolPart};
use rowan::ast::AstNode;

#[derive(Clone, Debug)]
pub struct OptionLeaf {
    pub path: String,
    pub leaf_type: LeafType,
    pub default: DefaultRule,
}

pub fn rust_leaf_options() -> Vec<OptionLeaf> {
    fn walk(path: &mut Vec<String>, node: &'static OptionNode, out: &mut Vec<OptionLeaf>) {
        for (name, child) in node.children {
            path.push((*name).to_owned());
            match child.kind {
                OptionKind::Group => walk(path, child, out),
                OptionKind::Leaf(leaf_type) => {
                    out.push(OptionLeaf { path: path.join("."), leaf_type, default: child.default })
                }
            }
            path.pop();
        }
    }
    let mut out = Vec::new();
    let mut path = Vec::new();
    walk(&mut path, &OPTION_ROOT, &mut out);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

pub fn module_files(root: &Path) -> Vec<PathBuf> {
    let mut files = vec![root.join("nix/modules/r9-node-options.nix")];
    let dir = root.join("nix/modules/r9");
    let mut domain: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("read {}: {error}", dir.display()))
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "nix"))
        .collect();
    domain.sort();
    files.extend(domain);
    files
}

pub fn nix_leaf_options(root: &Path) -> Result<Vec<String>, String> {
    let mut paths = BTreeSet::new();
    for file in module_files(root) {
        let text = fs::read_to_string(&file)
            .map_err(|error| format!("read {}: {error}", file.display()))?;
        let parse = rnix::Root::parse(&text);
        if let Some(error) = parse.errors().first() {
            return Err(format!("{}: parse error: {error}", file.display()));
        }
        let expr = parse.tree().expr().ok_or_else(|| format!("{}: empty file", file.display()))?;
        let mut lets = Vec::new();
        let body = peel_expr(expr, &mut lets)
            .ok_or_else(|| format!("{}: no module attrset", file.display()))?;
        let Expr::AttrSet(body_set) = body else {
            return Err(format!("{}: module body is not an attrset", file.display()));
        };
        let mut roles = Vec::new();
        for let_in in &lets {
            for entry in let_in.entries() {
                let Entry::AttrpathValue(value) = entry else { continue };
                let Some(keys) = static_attrpath(&value) else { continue };
                if keys == ["desktopColorRoles"] {
                    let Some(expr) = value.value() else { continue };
                    let Expr::List(list) = expr else { continue };
                    for item in list.items() {
                        if let Expr::Str(string) = item
                            && let Some(literal) = single_string_literal(&string)
                        {
                            roles.push(literal);
                        }
                    }
                }
            }
        }
        let mut found_options = false;
        for entry in body_set.entries() {
            let Entry::AttrpathValue(value) = entry else { continue };
            let Some(keys) = static_attrpath(&value) else { continue };
            if keys.first().map(String::as_str) != Some("options") {
                continue;
            }
            found_options = true;
            let expr =
                value.value().ok_or_else(|| format!("{}: option missing value", file.display()))?;
            if keys.len() == 1 {
                let Expr::AttrSet(options) = expr else {
                    return Err(format!("{}: options is not an attrset", file.display()));
                };
                walk_nix_options(&options, &[], &roles, &mut paths)
                    .map_err(|error| format!("{}: {error}", file.display()))?;
            } else {
                classify_nix_option(keys[1..].to_vec(), expr, &roles, &mut paths)
                    .map_err(|error| format!("{}: {error}", file.display()))?;
            }
        }
        if !found_options {
            return Err(format!("{}: options attrset missing", file.display()));
        }
    }
    Ok(paths.into_iter().collect())
}

fn walk_nix_options(
    set: &ast::AttrSet,
    prefix: &[String],
    roles: &[String],
    out: &mut BTreeSet<String>,
) -> Result<(), String> {
    for entry in set.entries() {
        match entry {
            Entry::AttrpathValue(value) => {
                let keys = static_attrpath(&value)
                    .ok_or_else(|| "non-static attrpath in options".to_owned())?;
                let mut path = prefix.to_vec();
                path.extend(keys);
                let expr = value.value().ok_or_else(|| "option missing value".to_owned())?;
                classify_nix_option(path, expr, roles, out)?;
            }
            Entry::Inherit(_) => return Err("inherit in options attrset".to_owned()),
        }
    }
    Ok(())
}

fn classify_nix_option(
    path: Vec<String>,
    expr: Expr,
    roles: &[String],
    out: &mut BTreeSet<String>,
) -> Result<(), String> {
    match expr {
        Expr::AttrSet(set) => walk_nix_options(&set, &path, roles, out),
        Expr::Paren(paren) => {
            let inner = paren.expr().ok_or_else(|| "empty paren".to_owned())?;
            classify_nix_option(path, inner, roles, out)
        }
        Expr::Apply(app) => {
            let text = app.syntax().text().to_string();
            if text.trim_start().starts_with("lib.genAttrs desktopColorRoles") {
                if roles.is_empty() {
                    return Err(format!(
                        "{}: lib.genAttrs desktopColorRoles but roles list is empty",
                        path.join(".")
                    ));
                }
                for role in roles {
                    let mut expanded = path.clone();
                    expanded.push(role.clone());
                    add_nix_leaf(expanded, out);
                }
            } else if text.contains("mkOption") && text.contains("beaconSubmodule") {
                for field in ["enable", "instance", "requiredGroups", "tags"] {
                    let mut expanded = path.clone();
                    expanded.push(field.to_owned());
                    add_nix_leaf(expanded, out);
                }
            } else {
                add_nix_leaf(path, out);
            }
            Ok(())
        }
        _ => {
            add_nix_leaf(path, out);
            Ok(())
        }
    }
}

fn add_nix_leaf(path: Vec<String>, out: &mut BTreeSet<String>) {
    if path.first().map(String::as_str) == Some("system")
        && (path.get(1).map(String::as_str) == Some("assertions")
            || path.get(1).map(String::as_str) == Some("build"))
    {
        return;
    }
    if path.is_empty() {
        return;
    }
    out.insert(path.join("."));
}

fn peel_expr(expr: Expr, lets: &mut Vec<ast::LetIn>) -> Option<Expr> {
    match expr {
        Expr::Lambda(lambda) => peel_expr(lambda.body()?, lets),
        Expr::LetIn(let_in) => {
            lets.push(let_in.clone());
            peel_expr(let_in.body()?, lets)
        }
        Expr::Paren(paren) => peel_expr(paren.expr()?, lets),
        other => Some(other),
    }
}

fn static_attrpath(value: &ast::AttrpathValue) -> Option<Vec<String>> {
    let attrpath = value.attrpath()?;
    let mut keys = Vec::new();
    for attr in attrpath.attrs() {
        keys.push(static_attr_key(&attr)?);
    }
    if keys.is_empty() { None } else { Some(keys) }
}

fn static_attr_key(attr: &Attr) -> Option<String> {
    match attr {
        Attr::Ident(ident) => Some(ident.syntax().text().to_string()),
        Attr::Str(string) => single_string_literal(string),
        Attr::Dynamic(_) => None,
    }
}

fn single_string_literal(string: &ast::Str) -> Option<String> {
    let parts = string.normalized_parts();
    if parts.len() == 1
        && let InterpolPart::Literal(literal) = &parts[0]
    {
        return Some(literal.clone());
    }
    None
}

pub fn normalized_pointer(path: &str) -> Vec<String> {
    let mapped = match path {
        "boot.kernelParams" => "kernelParams",
        "services.dmz.web.enable" => "services.dmz.webEnable",
        "services.dmz.enroll.enable" => "services.dmz.enrollEnable",
        "services.dmz.edge.enable" => "services.dmz.edgeEnable",
        "services.gpu.inferDaemon.enable" => "services.gpu.inferDaemon",
        "services.desktop.vdbar.enable" => "services.desktop.vdbarEnable",
        "services.desktop.vdbar.localWorkspaces" => "services.desktop.localWorkspaces",
        other => other,
    };
    mapped.split('.').map(ToOwned::to_owned).collect()
}

pub fn lookup_pointer<'a>(
    value: &'a serde_json::Value,
    pointer: &[String],
) -> Option<&'a serde_json::Value> {
    let mut current = value;
    for segment in pointer {
        match current.as_object()?.get(segment) {
            Some(next) => current = next,
            None if pointer.len() == 3
                && pointer[0] == "services"
                && pointer[1] == "desktop"
                && pointer[2] == "startupWindows" =>
            {
                // Contract C: startupWindows is omitted from canonical JSON when empty.
                static OMITTED: serde_json::Value = serde_json::Value::Null;
                return Some(&OMITTED);
            }
            None => return None,
        }
    }
    Some(current)
}

pub fn format_leaf_type(leaf_type: LeafType) -> String {
    match leaf_type {
        LeafType::Bool => "bool".to_owned(),
        LeafType::Int => "int".to_owned(),
        LeafType::Str => "str".to_owned(),
        LeafType::NullOrStr => "null or str".to_owned(),
        LeafType::Enum(values) => {
            format!(
                "enum ({})",
                values.iter().map(|value| format!("\"{value}\"")).collect::<Vec<_>>().join(" | ")
            )
        }
        LeafType::ListOfStr => "list of str".to_owned(),
        LeafType::ListOfInt => "list of int".to_owned(),
        LeafType::ListOfAttrs => "list of attrsets".to_owned(),
        LeafType::IntOrStr => "int or str".to_owned(),
        LeafType::Attrs => "attrs".to_owned(),
        LeafType::AttrsOfStr => "attrs of str".to_owned(),
        LeafType::AttrsOfInt => "attrs of int".to_owned(),
        LeafType::AttrsOfAttrs => "attrs of attrs".to_owned(),
    }
}

pub fn format_default(default: DefaultRule) -> String {
    match default {
        DefaultRule::None => "required".to_owned(),
        DefaultRule::Bool(value) => value.to_string(),
        DefaultRule::Int(value) => value.to_string(),
        DefaultRule::Str(value) => format!("{value:?}"),
        DefaultRule::Null => "null".to_owned(),
        DefaultRule::List(items) => format!(
            "[ {} ]",
            items.iter().map(|item| format!("{item:?}")).collect::<Vec<_>>().join(" ")
        ),
        DefaultRule::IntList(items) => {
            format!("[ {} ]", items.iter().map(i64::to_string).collect::<Vec<_>>().join(" "))
        }
        DefaultRule::EmptyAttrs => "{ }".to_owned(),
        DefaultRule::SharedMountsDefault => "{ r9host = \"/usr\"; }".to_owned(),
        DefaultRule::Arch => "arch (x86_64, aarch64, or riscv64)".to_owned(),
        DefaultRule::HardwarePlatform => "aarch64 ? \"virt\" : \"q35\"".to_owned(),
        DefaultRule::AuthoritySigningKid => "\"company-seed\" ? 2 : 1".to_owned(),
        DefaultRule::UnlockPolicy => {
            "company-seed ? dual-operator : join ? platform-seed : passphrase".to_owned()
        }
        DefaultRule::VentiTarget => "services.venti.enable ? \"local\" : \"discover\"".to_owned(),
        DefaultRule::GpuHeadless => "!services.desktop.enable".to_owned(),
        DefaultRule::AudioEnable => "services.desktop.enable".to_owned(),
        DefaultRule::AudioMuxEnable => "services.audio.enable".to_owned(),
        DefaultRule::AudioInstance => "networking.sysname".to_owned(),
        DefaultRule::R9slKernel => {
            "aarch64 ? \"/boot/linux/Image\" : \"/boot/linux/bzImage\"".to_owned()
        }
        DefaultRule::InitrdPackages => "r9pkgs.profile_packages boot.initrd.profile".to_owned(),
        DefaultRule::SystemPackages => {
            "r9pkgs.base_system_packages ++ roleSystemPackages".to_owned()
        }
        DefaultRule::SourceTrees => {
            "r9pkgs.role_source_trees { desktopEnable; ttfFont; starshipEnable }".to_owned()
        }
        DefaultRule::BootRootMethod => {
            "fossil.enable && fossil.partition != null ? \"fossil\" : \"paqfs\"".to_owned()
        }
        DefaultRule::BootLoaderFirmware => "aarch64 ? \"virt\" : \"uefi\"".to_owned(),
        DefaultRule::BootKernelProfile => "aarch64 ? \"virt\" : \"q35\"".to_owned(),
        DefaultRule::EnrollsrvEnable => "services.dmz.enroll.enable".to_owned(),
        DefaultRule::CrlsyncEnable => "mesh.join.enable".to_owned(),
    }
}

fn add_code(codes: &mut Vec<&'static str>, code: &'static str) {
    if !codes.contains(&code) {
        codes.push(code);
    }
}

pub fn validation_codes(path: &str) -> Vec<&'static str> {
    let mut codes = Vec::new();
    match path {
        "system.arch" => {
            add_code(&mut codes, "E_INVALID_ARCH");
        }
        "networking.sysname" => {
            add_code(&mut codes, "E_INVALID_SYSNAME");
        }
        "environment.variables" => {
            add_code(&mut codes, "E_ENV_VAR_NAME");
        }
        "environment.systemPackages" => {
            add_code(&mut codes, "E_UNKNOWN_PKG");
        }
        "environment.sourceTrees" => {
            add_code(&mut codes, "E_UNKNOWN_PKG");
            add_code(&mut codes, "E_SOURCE_TREE_INVALID_PKG");
        }
        "environment.namespace.extraBinds" => {
            add_code(&mut codes, "E_NAMESPACE_LINE");
        }
        "time.timeZone" => {
            add_code(&mut codes, "E_INVALID_TIMEZONE");
        }
        "mesh.authority.enable" | "mesh.join.enable" => {
            add_code(&mut codes, "E_TOPOLOGY_CONFLICT");
            add_code(&mut codes, "E_TOPOLOGY_UNSET");
        }
        "mesh.authority.mode" => {
            add_code(&mut codes, "E_INVALID_AUTH_MODE");
            add_code(&mut codes, "E_DMZ_REQUIRES_SUBORDINATE_MODE");
        }
        "mesh.authority.rootCaPub" | "mesh.join.rootCaPub" => {
            add_code(&mut codes, "E_INVALID_ED25519_PUB_HEX");
        }
        "mesh.authority.clusterPskRef" => {
            add_code(&mut codes, "E_INLINE_SECRET_FORBIDDEN");
        }
        "mesh.authority.attenuatedGroups" => {
            add_code(&mut codes, "E_DMZ_PRIVILEGE_LEAK");
        }
        "mesh.join.enrollmentMethod" => {
            add_code(&mut codes, "E_INVALID_ENROLL_METHOD");
            add_code(&mut codes, "E_MISSING_TOKEN_FILE");
        }
        "mesh.join.tokenFile" => {
            add_code(&mut codes, "E_MISSING_TOKEN_FILE");
        }
        "mesh.discover.unhealthyAfterSec" | "mesh.discover.deadAfterSec" => {
            add_code(&mut codes, "E_DISCOVER_TIMEOUT_ORDER");
        }
        "security.factotum.vaultPath" => {
            add_code(&mut codes, "E_INLINE_SECRET_FORBIDDEN");
        }
        "security.rbac.enable" => {
            add_code(&mut codes, "E_RBAC_POLICY_REQUIRED");
        }
        "security.rbac.policyPath" => {
            add_code(&mut codes, "E_RBAC_POLICY_REQUIRED");
            add_code(&mut codes, "E_INLINE_SECRET_FORBIDDEN");
        }
        "security.rbac.trustKeyPath" | "security.rbac.membershipPath" => {
            add_code(&mut codes, "E_INLINE_SECRET_FORBIDDEN");
        }
        "mesh.rbac.policySeq" => {
            add_code(&mut codes, "E_RBAC_QUOTA");
        }
        "mesh.rbac.federation"
        | "mesh.rbac.principalOverrides"
        | "mesh.rbac.quotaProfiles"
        | "mesh.rbac.roles"
        | "mesh.rbac.scopes" => {
            add_code(&mut codes, "E_RBAC_QUOTA");
        }
        "users.principals" => {
            add_code(&mut codes, "E_INVALID_UID");
        }
        "boot.initrd.profile" => {
            add_code(&mut codes, "E_INITRD_MISSING_BOOT");
        }
        "boot.initrd.packages" => {
            add_code(&mut codes, "E_UNKNOWN_PKG");
            add_code(&mut codes, "E_INITRD_FORBIDDEN_PKG");
            add_code(&mut codes, "E_INITRD_MISSING_BOOT");
        }
        "boot.kernelParams" => {
            add_code(&mut codes, "E_ARGV_LIMIT_128B");
        }
        "boot.root.method" | "boot.root.device" => {
            add_code(&mut codes, "E_BOOT_ROOT_DEVICE_REQUIRED");
        }
        "boot.nvram.unlockPolicy" => {
            add_code(&mut codes, "E_INVALID_UNLOCK_POLICY");
        }
        "boot.debug.smp" => {
            add_code(&mut codes, "E_BOOT_SMP_RANGE");
        }
        "system.activationScripts" => {
            add_code(&mut codes, "E_HOOK_NAME");
        }
        "system.activationContinueOnError" => {
            add_code(&mut codes, "E_HOOK_REFERENCE");
        }
        "services.venti.enable" | "services.venti.arenas" | "services.venti.index" => {
            add_code(&mut codes, "E_VENTI_MISSING_PARTITIONS");
        }
        "hardware.platform" => add_code(&mut codes, "E_HW_PLATFORM_ARCH"),
        "hardware.extraKernelFeatures" => add_code(&mut codes, "E_HW_UNKNOWN_FEATURE"),
        _ => {}
    }
    match path {
        "services.venti.compression" => add_code(&mut codes, "E_INVALID_COMPRESSION"),
        "services.venti.budgetMiB" => add_code(&mut codes, "E_VENTI_BUDGET_MIN"),
        "services.fossil.enable" => {
            add_code(&mut codes, "E_FOSSIL_MISSING_PARTITION");
            add_code(&mut codes, "E_FOSSIL_MISSING_LOCAL_VENTI");
        }
        "services.fossil.partition" => {
            add_code(&mut codes, "E_FOSSIL_MISSING_PARTITION");
            add_code(&mut codes, "E_BOOT_ROOT_DEVICE_REQUIRED");
        }
        "services.fossil.ventiTarget" => add_code(&mut codes, "E_FOSSIL_MISSING_LOCAL_VENTI"),
        "services.fossil.budgetMiB" => add_code(&mut codes, "E_FOSSIL_BUDGET_MIN"),
        "services.fossil.rbacPolicy" | "services.fossil.rbacKey" | "services.fossil.ctlPath" => {
            add_code(&mut codes, "E_FOSSIL_RBAC_KEY_REQUIRED")
        }
        "services.cpu.migration.maxPreCopyRounds" => add_code(&mut codes, "E_MIG_ROUNDS_RANGE"),
        "services.dmz.enroll.enable" => {
            add_code(&mut codes, "E_DMZ_REQUIRES_SUBORDINATE_MODE");
            add_code(&mut codes, "E_DMZ_PRIVILEGE_LEAK");
        }
        "services.roads.enable" | "services.roads.issuerUrl" => {
            add_code(&mut codes, "E_ROADS_ISSUER_REQUIRED");
        }
        "services.roads.storePath"
        | "services.enrollsrv.ticketStorePath"
        | "services.crlsync.targetPath" => add_code(&mut codes, "E_INLINE_SECRET_FORBIDDEN"),
        "services.rexec.enable"
        | "services.rexec.listenAddr"
        | "services.rexec.service"
        | "services.rexec.dom"
        | "services.rexec.user"
        | "services.rexec.profile"
        | "services.rexec.witness"
        | "services.rexec.nodeDigest"
        | "services.rexec.epochFloor" => add_code(&mut codes, "E_REXEC_CONFIG"),
        "services.rexec.rpc"
        | "services.rexec.publication"
        | "services.rexec.receipt" => {
            add_code(&mut codes, "E_INLINE_SECRET_FORBIDDEN");
            add_code(&mut codes, "E_REXEC_CONFIG");
        }
        "services.rexec.uid" => {
            add_code(&mut codes, "E_INVALID_UID");
            add_code(&mut codes, "E_REXEC_CONFIG");
        }
        "services.desktop.background.image" => add_code(&mut codes, "E_DESKTOP_PATH"),
        "services.desktop.background.fit" => add_code(&mut codes, "E_DESKTOP_FIT"),
        "services.desktop.background.color" => add_code(&mut codes, "E_DESKTOP_COLOR"),
        "services.desktop.theme.preset" => add_code(&mut codes, "E_DESKTOP_PRESET"),
        "services.desktop.theme.borderWidth" => add_code(&mut codes, "E_DESKTOP_BORDER"),
        "services.desktop.theme.window.bevel.enable" => add_code(&mut codes, "E_DESKTOP_BORDER"),
        "services.desktop.theme.window.cornerRadius"
        | "services.desktop.theme.menu.cornerRadius"
        | "services.desktop.theme.menu.itemCornerRadius"
        | "services.desktop.theme.scrollbar.trackCornerRadius"
        | "services.desktop.theme.scrollbar.thumbCornerRadius" => {
            add_code(&mut codes, "E_DESKTOP_RADIUS")
        }
        "services.desktop.theme.menu.itemGap"
        | "services.desktop.theme.menu.itemInset" => add_code(&mut codes, "E_DESKTOP_MENU_LAYOUT"),
        "services.desktop.theme.menu.itemBevel.thickness" => add_code(&mut codes, "E_DESKTOP_BEVEL"),
        "services.desktop.effects.dropShadow.offsetX"
        | "services.desktop.effects.dropShadow.offsetY"
        | "services.desktop.effects.dropShadow.radius"
        | "services.desktop.effects.dropShadow.spread" => add_code(&mut codes, "E_DESKTOP_SHADOW"),
        "services.desktop.effects.dropShadow.color" => add_code(&mut codes, "E_DESKTOP_COLOR"),
        "services.desktop.effects.dropShadow.opacity"
        | "services.desktop.effects.windowOpacity.focused"
        | "services.desktop.effects.windowOpacity.unfocused" => {
            add_code(&mut codes, "E_DESKTOP_OPACITY")
        }
        "services.desktop.shell.font.source" | "services.desktop.shell.font.family" => {
            add_code(&mut codes, "E_DESKTOP_FONT_SOURCE")
        }
        "services.desktop.shell.font.path" => {
            add_code(&mut codes, "E_DESKTOP_PATH");
            add_code(&mut codes, "E_DESKTOP_FONT_SOURCE");
        }
        "services.desktop.shell.font.fallbackPaths" => add_code(&mut codes, "E_DESKTOP_PATH"),
        "services.desktop.shell.font.scale"
        | "services.desktop.shell.font.size"
        | "services.desktop.shell.font.lineSpacing"
        | "services.desktop.shell.font.padding" => add_code(&mut codes, "E_DESKTOP_FONT_METRICS"),
        "services.desktop.shell.font.weight" => add_code(&mut codes, "E_DESKTOP_FONT_WEIGHT"),
        "services.desktop.input.mouse.bindings" => {
            add_code(&mut codes, "E_DESKTOP_BINDING");
            add_code(&mut codes, "E_DESKTOP_BINDING_CONFLICT");
        }
        "services.desktop.input.mouse.chordWindowMs"
        | "services.desktop.input.mouse.chordSlopPx" => {
            add_code(&mut codes, "E_DESKTOP_CHORD_TIMING")
        }
        "services.desktop.input.scroll.linesPerStep" => add_code(&mut codes, "E_DESKTOP_SCROLL"),
        "services.desktop.ornaments.dwellDelayMs"
        | "services.desktop.ornaments.growthTickMs" => {
            add_code(&mut codes, "E_DESKTOP_ORNAMENT_TIMING")
        }
        "services.desktop.ornaments.defaultTheme" => {
            add_code(&mut codes, "E_DESKTOP_ORNAMENT_THEME")
        }
        "services.desktop.ornaments.pillarLedges"
        | "services.desktop.ornaments.pillarFade" => {
            add_code(&mut codes, "E_DESKTOP_ORNAMENT_PILLAR")
        }
        "services.desktop.startupWindows" => {
            add_code(&mut codes, "E_DESKTOP_STARTUP_WINDOW");
        }
        "services.desktop.bar.position" => add_code(&mut codes, "E_DESKTOP_BAR_POS"),
        "services.audio.mux.sampleRate" => add_code(&mut codes, "E_AUDIO_SAMPLE_RATE"),
        "services.audio.mux.channels" => add_code(&mut codes, "E_AUDIO_CHANNELS"),
        "services.webfs.maxRedirects" => add_code(&mut codes, "E_WEBFS_REDIRECTS"),
        "programs.git.geometricFactor" => add_code(&mut codes, "E_GIT_GEOMETRIC_FACTOR"),
        "programs.git.packCacheMiB" => add_code(&mut codes, "E_GIT_PACK_CACHE"),
        "programs.rc.lineEditor" => add_code(&mut codes, "E_RC_LINE_EDITOR"),
        "programs.rc.completions.dirs" | "programs.rc.history.path" => {
            add_code(&mut codes, "E_RC_PATH")
        }
        "programs.rc.autosuggest.sources" => add_code(&mut codes, "E_RC_SUGGEST_SOURCE"),
        "programs.rc.history.maxEntries" => add_code(&mut codes, "E_RC_HISTORY_LIMIT"),
        "programs.starship.mode" => add_code(&mut codes, "E_STARSHIP_MODE"),
        "programs.starship.preset" => add_code(&mut codes, "E_STARSHIP_PRESET"),
        "programs.starship.configPath" => add_code(&mut codes, "E_STARSHIP_PATH"),
        "programs.starship.extraToml" => add_code(&mut codes, "E_STARSHIP_TOML"),
        "programs.starship.settings.commandTimeoutMs" => add_code(&mut codes, "E_STARSHIP_TIMEOUT"),
        "programs.starship.settings.palette" => add_code(&mut codes, "E_STARSHIP_PALETTE"),
        "programs.starship.settings.palettes" => add_code(&mut codes, "E_STARSHIP_COLOR"),
        "programs.starship.settings.envVar"
        | "programs.starship.settings.custom"
        | "programs.starship.settings.modules.directory.truncationLength"
        | "programs.starship.settings.modules.gitBranch.truncationLength"
        | "programs.starship.settings.modules.hostname.trimAt"
        | "programs.starship.settings.modules.cmdDuration.minTime"
        | "programs.starship.settings.modules.jobs.threshold"
        | "programs.starship.settings.modules.memoryUsage.threshold" => {
            add_code(&mut codes, "E_STARSHIP_MODULE")
        }
        "users.users" => add_code(&mut codes, "E_UNKNOWN_PKG"),
        _ => {}
    }
    if path.starts_with("services.desktop.theme.colors.") {
        add_code(&mut codes, "E_DESKTOP_COLOR");
    }
    if path.starts_with("programs.rc.syntaxHighlight.colors.") {
        add_code(&mut codes, "E_RC_COLOR");
    }
    if path.starts_with("hardware.drivers.") && path.ends_with(".enable") {
        add_code(&mut codes, "E_HW_DRIVER_ARCH");
        add_code(&mut codes, "E_HW_DRIVER_DEP");
    }
    codes
}

pub fn rebuild_effect(path: &str) -> &'static str {
    match path {
        "system.stateVersion" => "Pinned in canonical spec and generation digest.",
        "system.arch" => "Selects amd64/arm64 package tree, manifest arch= and bootfile.",
        "hardware.platform" => "Selects platform hardware model, dtb and driver feature set.",
        "hardware.dtb" => "Device tree blob path projected into the generation boot artifacts.",
        "hardware.extraKernelFeatures" => "Appended to kernelFeatures for kernel config build.",
        "system.rootfsScore" => "Manifest rootfs=, r9.rootfs menu key and rootfs.vac artifact.",
        "system.pkgIndex" => "Signed R9PKG01 index consumed by generation package resolution.",
        "system.pkgIndexPubkey" => "Trusted Ed25519 package index public key for R9PKG01 verification.",
        "system.autoUpgrade.enable" => {
            "Emits r9-cfg-agent daemon watching /n/dom/<domain>/nodes/<sysname>.nix."
        }
        "system.autoUpgrade.allowReboot" => "Projected into canonical spec and generation digest.",
        "system.activationScripts" => {
            "Written to hooks/system.activationScripts/<name>, run by boot-activate in name order."
        }
        "system.activationContinueOnError" => {
            "hooks.manifest continue column: a failing hook that does not stop the activation."
        }
        "boot.initrd.profile" => {
            "Selects initrd package profile used by pkgs.lock/initrd.paq build."
        }
        "boot.initrd.packages" => "Resolved initrd package set written to pkgs.lock/initrd.paq.",
        "boot.loader.partition" => "Projected into canonical spec and generation digest.",
        "boot.loader.maxGenerations" => "Projected into canonical spec and generation digest.",
        "boot.loader.firmware" => "Projected into canonical spec and generation digest.",
        "boot.root.method" => "Rendered as svc/plan9.ini.frag bootargs= mode.",
        "boot.root.device" => "Rendered as svc/plan9.ini.frag bootargs=fossil!<device>.",
        "boot.root.indexDevice" => "Rendered as svc/plan9.ini.frag bootargs isect suffix.",
        "boot.root.budgetMiB" => "Rendered as svc/plan9.ini.frag fossilbudget=.",
        "boot.kernelParams" => "Manifest kernel= and plan9.ini [gen] kernel parameter lines.",
        "boot.preActivationCommands" | "boot.postBootCommands" => {
            "Written to hooks/<phase>; run by boot-activate in its phase (hooks.manifest)."
        }
        "boot.kernelProfile" => "Projected into canonical spec and generation digest.",
        "boot.service" => "Projected into canonical spec and generation digest; names the rc init runs.",
        "boot.nvram.partition" => "Manifest nvram= and plan9.ini r9.nvram= keys.",
        "boot.nvram.unlockPolicy" => "Projected into canonical spec; nvram-seal policy input.",
        "boot.swap.partition" | "boot.swap.ramTierMiB" | "boot.swap.encrypted" => {
            "Projected into canonical spec and generation digest."
        }
        "boot.debug.flags"
        | "boot.debug.smp"
        | "boot.debug.console"
        | "boot.debug.aeadLoopback" => "Rendered in svc/plan9.ini.frag debug fields.",
        "boot.disks.devices" => "Projected into canonical spec and generation digest.",
        "environment.systemPackages" => {
            "Resolved via R9PKG01 index into generation sw/bin and pkgs.lock."
        }
        "environment.sourceTrees" => "Resolved source package trees into the generation payload.",
        "environment.variables" => "Written to svc/env.seed as key=value lines.",
        "environment.namespace.extraBinds" => "Written to svc/namespace.extra.",
        "networking.sysname" => "Manifest sysname=, boot menu, agent watch path and unit inputs.",
        "networking.domain" => "Manifest domain=, discover/domd/enrollsrv/crlsync unit arguments.",
        "networking.interfaces"
        | "networking.requireNoLegacy"
        | "networking.nameservers"
        | "networking.dhcp.enable"
        | "networking.ipv6.slaac"
        | "networking.ndb.extraLines" => "Projected into canonical spec and generation digest.",
        "time.timeZone" => "Written to svc/timezone.",
        "time.ntp.enable" | "time.ntp.servers" => {
            "Projected into canonical spec and generation digest."
        }
        "mesh.authority.enable" => "Emits domd, exportfs.dom and beacon.dom units.",
        "mesh.authority.mode" => "Selects authority validation profile; projected into spec.",
        "mesh.authority.rootCaPub" => {
            "Package-index signature key fallback when join rootCaPub is unset."
        }
        "mesh.authority.activeSigningKid" => "Passed to the domd -k unit argument.",
        "mesh.authority.clusterPskRef"
        | "mesh.authority.crlValidityHours"
        | "mesh.authority.fleetNodesDir" => "Projected into canonical spec and generation digest.",
        "mesh.authority.attenuatedGroups" => "Written to svc/dmz-enroll.cfg groups line.",
        "mesh.join.enable" => "Projected into canonical spec; enables join-mode validation.",
        "mesh.join.authorityEndpoints"
        | "mesh.join.enrollmentMethod"
        | "mesh.join.tokenFile"
        | "mesh.join.bundleFile"
        | "mesh.join.requestedGroups" => "Projected into canonical spec and generation digest.",
        "mesh.join.rootCaPub" => "Package-index signature key fallback.",
        "mesh.discover.enable" => "Emits discover daemon unit.",
        "mesh.discover.unhealthyAfterSec" => "Passed to discover --unhealthy-after.",
        "mesh.discover.deadAfterSec" => "Passed to discover --dead-after.",
        "mesh.discover.meshScale" => "Rendered as svc/plan9.ini.frag meshscale=.",
        "mesh.discover.autoMountDom" | "mesh.discover.softUnionMounts" => {
            "Projected into canonical spec and generation digest."
        }
        "mesh.rbac.policySeq" => {
            "Projected into canonical spec and generation digest as a full-width decimal string."
        }
        "security.factotum.vaultPath"
        | "security.factotum.autoReloadCrl"
        | "security.factotum.residentProfile"
        | "security.factotum.supervise"
        | "security.rbac.enable"
        | "security.rbac.policyPath"
        | "security.rbac.trustKeyPath"
        | "security.rbac.membershipPath" => {
            "Projected into canonical spec/digest; security policy input."
        }
        "programs.git.enable" => "Writes svc/git.cfg and auto-wires r9-git package.",
        "programs.gfx05.enable" => "Auto-wires the gfx05 package (GFX-05's program); no unit.",
        "programs.git.geometricFactor"
        | "programs.git.packCacheMiB"
        | "programs.git.allowFullRepack"
        | "programs.git.defaultBranch"
        | "programs.git.userName"
        | "programs.git.userEmail" => "Written to svc/git.cfg.",
        "programs.toolchain.enable"
        | "programs.toolchain.rustcBackend"
        | "programs.toolchain.clangEnable"
        | "programs.toolchain.apexSysroot"
        | "programs.toolchain.vendorDir"
        | "programs.toolchain.pipeProcMacros" => {
            "Projected into canonical spec/digest; toolchain metadata."
        }
        "programs.rc.enable" => "Emits svc/rc.cfg for interactive rc when enabled.",
        "programs.rc.lineEditor"
        | "programs.rc.trueColor"
        | "programs.rc.syntaxHighlight.enable"
        | "programs.rc.completions.enable"
        | "programs.rc.completions.menu"
        | "programs.rc.completions.dirs"
        | "programs.rc.autosuggest.enable"
        | "programs.rc.autosuggest.sources"
        | "programs.rc.history.enable"
        | "programs.rc.history.path"
        | "programs.rc.history.maxEntries"
        | "programs.rc.history.ignoreDuplicates"
        | "programs.rc.history.ignoreSpace" => "Written to svc/rc.cfg.",
        "programs.starship.enable" => {
            "Auto-wires r9-starship and emits svc/starship.toml and svc/starship.rc."
        }
        "programs.starship.mode" => "Selects daemon unit vs oneshot prompt execution.",
        "programs.starship.preset"
        | "programs.starship.configPath"
        | "programs.starship.extraToml"
        | "programs.starship.settings.format"
        | "programs.starship.settings.rightFormat"
        | "programs.starship.settings.addNewline"
        | "programs.starship.settings.commandTimeoutMs"
        | "programs.starship.settings.palette"
        | "programs.starship.settings.palettes"
        | "programs.starship.settings.envVar"
        | "programs.starship.settings.custom" => "Serialized to svc/starship.toml.",
        "services.desktop.shell.font.fallbackPaths" => {
            "Written as repeated shell.font.fallbackPaths lines in svc/desktop.cfg."
        }
        "services.desktop.shell.trueColor" => {
            "Written as shell.trueColor in svc/desktop.cfg and exports COLORTERM=truecolor."
        }
        "users.principals" => {
            "Projected identity map with full-width canonical decimal UID strings."
        }
        "users.users" => "User packages contribute to generation package set; profiles projected.",
        "services.venti.enable" => {
            "Emits venti (ventisrv) and beacon.venti units plus svc/venti.cfg."
        }
        "services.venti.listenAddr" => "ventisrv --listen argument and beacon port.",
        "services.venti.arenas" => "ventisrv --dev first arena and svc/venti.cfg arenas lines.",
        "services.venti.index" => "ventisrv --index first isect and svc/venti.cfg isect lines.",
        "services.venti.compression" => "Written to svc/venti.cfg compression.",
        "services.venti.bloomMiB"
        | "services.venti.budgetMiB"
        | "services.venti.gcInterval"
        | "services.venti.trimEnable" => "Projected into canonical spec and generation digest.",
        "services.venti.beacon.enable" => "Beacon metadata for beacon.venti (with venti unit).",
        "services.venti.beacon.instance" => "beacon.venti -r venti:<instance>.",
        "services.venti.beacon.requiredGroups" => "Projected beacon group metadata.",
        "services.venti.beacon.tags" => "beacon.venti -t tag CSV.",
        "services.fossil.enable" => {
            "Emits fossil (fossilsrv) and beacon.fossil units plus svc/fossil.cfg."
        }
        "services.fossil.partition" => "fossilsrv --dev and svc/fossil.cfg fsys main config.",
        "services.fossil.ventiTarget" => "Written to svc/fossil.cfg fsys main venti.",
        "services.fossil.snapshotInterval" => "Written to svc/fossil.cfg snaptime -s.",
        "services.fossil.listenAddr" => "fossilsrv --listen and svc/fossil.cfg listen.",
        "services.fossil.indexPartition" => {
            "fossilsrv --index and svc/plan9.ini.frag isect suffix."
        }
        "services.fossil.budgetMiB" => "fossilsrv --budget.",
        "services.fossil.rbacPolicy" | "services.fossil.rbacKey" => {
            "fossilsrv --rbac/--rbac-key arguments."
        }
        "services.fossil.ctlPath" => "fossilsrv --ctl argument.",
        "services.fossil.beacon.enable" => "Beacon metadata for beacon.fossil (with fossil unit).",
        "services.fossil.beacon.instance" => "beacon.fossil -r fossil:<instance>.",
        "services.fossil.beacon.requiredGroups" => "Projected beacon group metadata.",
        "services.fossil.beacon.tags" => "beacon.fossil -t tag CSV.",
        "services.cpu.enable" => "Emits beacon.cpu and exportfs.cpu/migd units as applicable.",
        "services.cpu.exportRoot" => "exportfs.cpu -r argument.",
        "services.cpu.requiredGroups" => "Projected beacon group labels/GIDs; resolved through the directory.",
        "services.cpu.migration.enable" => {
            "Emits migd daemon and beacon.mig units when CPU is enabled."
        }
        "services.cpu.migration.mode" => "migd --live or --sim flag.",
        "services.cpu.migration.listenAddr" => "migd --listen argument.",
        "services.cpu.migration.maxConcurrentIn"
        | "services.cpu.migration.maxPreCopyRounds"
        | "services.cpu.migration.stopAndCopyThresholdPages"
        | "services.cpu.migration.cutoverDeadlineMs"
        | "services.cpu.migration.evacuateOnDrain" => {
            "Projected into canonical spec and generation digest."
        }
        "services.gpu.enable" => "Emits beacon.gpu unit.",
        "services.gpu.devices" => "Projected into canonical spec and generation digest.",
        "services.gpu.requiredGroups" => {
            "Projected beacon group labels/GIDs; resolved through the directory."
        }
        "services.gpu.headless" => "Adds venus,headless tag to beacon.gpu.",
        "services.gpu.inferDaemon.enable" => "Emits r9-infer daemon unit when GPU is enabled.",
        "services.desktop.enable" => "Emits rio unit and svc/desktop.cfg.",
        "services.desktop.windowManager" => "Projected into canonical spec and desktop.cfg source.",
        "services.desktop.vdbar.enable" => "Encoded as vdbar flag in svc/desktop.cfg.",
        "services.desktop.vdbar.localWorkspaces" => "Encoded as workspaces in svc/desktop.cfg.",
        "services.desktop.autoLaunch" => "Encoded as autolaunch lines in svc/desktop.cfg.",
        "services.desktop.startupWindows" => {
            "Encoded as startupWindow lines in svc/desktop.cfg."
        }
        "services.desktop.exportRemoteRio" => "Emits beacon.rio unit.",
        "services.desktop.bar.enable" => "Emits bar daemon unit.",
        "services.desktop.bar.position"
        | "services.desktop.bar.separator"
        | "services.desktop.bar.width"
        | "services.desktop.bar.dateFormat"
        | "services.desktop.bar.showSysstat"
        | "services.desktop.bar.showSwap" => "Maps to bar unit arguments.",
        "services.desktop.plumber.enable" => "Emits plumber unit and svc/plumbing.",
        "services.desktop.plumber.enableR9Enroll"
        | "services.desktop.plumber.rulesFiles"
        | "services.desktop.plumber.extraRules" => "Written to svc/plumbing.",
        "services.desktop.fbcons.enable" => "Emits fbcons daemon unit.",
        "services.desktop.fbcons.font" => "Projected into canonical spec and generation digest.",
        "services.desktop.ornaments.enable" => {
            "Encoded as ornaments.enable in svc/desktop.cfg when non-default; opts into living window ornaments."
        }
        "services.desktop.ornaments.dwellDelayMs"
        | "services.desktop.ornaments.growthTickMs"
        | "services.desktop.ornaments.defaultTheme"
        | "services.desktop.ornaments.pillarLedges"
        | "services.desktop.ornaments.pillarFade"
        | "services.desktop.ornaments.vineSway" => {
            "Written to svc/desktop.cfg as ornaments.<key> when non-default."
        }
        "services.audio.enable" => "Allows beacon.audio (when exportSink) and mux default unit.",
        "services.audio.exportSink" => "Emits beacon.audio unit when audio is enabled.",
        "services.audio.instance" => "beacon.audio -r audio:<instance>.",
        "services.audio.hwDelayMs" => "audiomux sink=local:0:0:<hwDelayMs> argument.",
        "services.audio.mux.enable" => "Emits audiomux daemon unit.",
        "services.audio.mux.sampleRate"
        | "services.audio.mux.channels"
        | "services.audio.mux.bufferMs" => "Maps to audiomux speed/channels/sink arguments.",
        "services.r9sl.enable" => "Emits r9sl unit and svc/r9sl.cfg.",
        "services.r9sl.vcpus"
        | "services.r9sl.memoryMiB"
        | "services.r9sl.kernel"
        | "services.r9sl.initramfs"
        | "services.r9sl.seamlessWayland" => "Written to svc/r9sl.cfg and r9sl unit arguments.",
        "services.r9sl.sharedMounts" => "Written as --share arguments and svc/r9sl.cfg lines.",
        "services.dmz.web.enable" => "Emits dmz-web unit and svc/dmz-web.cfg.",
        "services.dmz.enroll.enable" => "Emits dmz-enroll unit and svc/dmz-enroll.cfg.",
        "services.dmz.edge.enable" => "Emits dmz-edge unit and svc/dmz-edge.cfg.",
        "services.ccAgent.enable" => "always: r9-cc unit; auto: svc/ccAgent.auto; never: none.",
        "services.roads.enable" => "Emits roadssrv daemon unit.",
        "services.roads.listenAddr" => "roadssrv --listen argument.",
        "services.roads.issuerUrl"
        | "services.roads.storePath"
        | "services.roads.crlPublishIntervalSec" => {
            "Projected into canonical spec and generation digest."
        }
        "services.enrollsrv.enable" => "Emits enrollsrv daemon unit.",
        "services.enrollsrv.listenAddr" | "services.enrollsrv.certTtlHours" => {
            "Maps to enrollsrv serve addr=/lifetime= arguments."
        }
        "services.enrollsrv.ticketStorePath" => {
            "Projected into canonical spec; enrollsrv unit emitted when enabled."
        }
        "services.crlsync.enable" => "Emits crlsync daemon unit.",
        "services.crlsync.pollIntervalSec" | "services.crlsync.sources" => {
            "Maps to crlsync -i and source arguments."
        }
        "services.crlsync.keyFile" => "Maps to the crlsync -k argument.",
        "services.crlsync.targetPath" => "Projected into canonical spec and generation digest.",
        "services.rexec.enable" => {
            "Emits listen1 plus per-call rexexec only when enabled; disabled by default so TCP 17009 is not opened."
        }
        "services.rexec.listenAddr" => "listen1 address for the per-call rexexec listener.",
        "services.rexec.rpc"
        | "services.rexec.publication"
        | "services.rexec.receipt" => {
            "Absolute protected-profile/trust paths passed to per-call rexexec; projected into canonical spec and generation digest."
        }
        "services.rexec.service"
        | "services.rexec.dom"
        | "services.rexec.user"
        | "services.rexec.uid"
        | "services.rexec.profile"
        | "services.rexec.witness"
        | "services.rexec.nodeDigest"
        | "services.rexec.epochFloor" => {
            "Passed to per-call rexexec canonical argv; projected into canonical spec and generation digest."
        }
        "services.webfs.enable" => "Emits webfs daemon unit.",
        "services.webfs.mountPoint" | "services.webfs.srvName" | "services.webfs.userAgent" => {
            "Maps to webfs -m/-s/-A unit arguments."
        }
        "services.webfs.timeoutMs" | "services.webfs.maxRedirects" => {
            "Projected into canonical spec and generation digest."
        }
        "services.upas.enable" => "Emits upas unit and svc/upas.cfg.",
        "services.upas.maildir" | "services.upas.faceDict" => "Written to svc/upas.cfg.",
        "services.upas.imap.enable" => "Emits upas-imap daemon unit (with upas enabled).",
        "services.upas.imap.listenAddr" => "upas-imap --listen and svc/upas.cfg imap.listenAddr.",
        "services.upas.smtp.enable" => "Written to svc/upas.cfg smtp.enable.",
        "services.chat.enable" => "Emits chat-rs daemon unit.",
        "services.chat.srvName" => "Projected into canonical spec and generation digest.",
        _ => "Projected into canonical spec and generation digest.",
    }
}

fn table_cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

pub fn render_option_reference(root: &Path) -> Result<String, String> {
    let rust = rust_leaf_options();
    let nix = nix_leaf_options(root)?;
    let rust_paths: Vec<String> = rust.iter().map(|leaf| leaf.path.clone()).collect();
    if rust_paths != nix {
        let rust_set: BTreeSet<&str> = rust_paths.iter().map(String::as_str).collect();
        let nix_set: BTreeSet<&str> = nix.iter().map(String::as_str).collect();
        return Err(format!(
            "Nix and Rust option sets differ: only rust {:?}, only nix {:?}",
            rust_set.difference(&nix_set).collect::<Vec<_>>(),
            nix_set.difference(&rust_set).collect::<Vec<_>>()
        ));
    }
    let domains = [
        "system",
        "hardware",
        "boot",
        "environment",
        "networking",
        "time",
        "mesh",
        "security",
        "services",
        "programs",
        "users",
    ];
    let mut out = String::new();
    out.push_str("# Plan r9 Nix Option Reference\n\n");
    out.push_str("Generated mechanically from `OPTION_ROOT` in `sys/src/lib/r9-nixcfg/src/schema/` and the option declarations in `nix/modules/r9-node-options.nix` and `nix/modules/r9/*.nix`.\n\n");
    out.push_str(&format!(
        "Total leaf options: **{}** (Nix declared == Rust `OPTION_ROOT` == projected into `normalizedSpec`).\n\n",
        rust.len()
    ));
    out.push_str("| Domain | Leaf options |\n| :--- | ---: |\n");
    for domain in domains {
        let count = rust.iter().filter(|leaf| leaf.path.split('.').next() == Some(domain)).count();
        out.push_str(&format!("| `{domain}` | {count} |\n"));
    }
    out.push('\n');
    for domain in domains {
        let leaves: Vec<&OptionLeaf> =
            rust.iter().filter(|leaf| leaf.path.split('.').next() == Some(domain)).collect();
        out.push_str(&format!("## {domain} ({})\n\n", leaves.len()));
        out.push_str("| Option path | Type | Default | Validation `[E_*]` | r9-rebuild effect |\n");
        out.push_str("| :--- | :--- | :--- | :--- | :--- |\n");
        for leaf in leaves {
            let codes = validation_codes(&leaf.path);
            let validation = if codes.is_empty() {
                "—".to_owned()
            } else {
                codes.iter().map(|code| format!("[{code}]")).collect::<Vec<_>>().join(", ")
            };
            out.push_str(&format!(
                "| `{}` | {} | {} | {} | {} |\n",
                leaf.path,
                table_cell(&format_leaf_type(leaf.leaf_type)),
                table_cell(&format_default(leaf.default)),
                table_cell(&validation),
                table_cell(rebuild_effect(&leaf.path)),
            ));
        }
        out.push('\n');
    }
    out.push_str("Type-level validation codes `[E_INVALID_ARCH]`, `[E_INVALID_AUTH_MODE]`, `[E_INVALID_ENROLL_METHOD]`, `[E_INVALID_UNLOCK_POLICY]`, and `[E_INVALID_COMPRESSION]` are reported by `r9-nixcfg` and mirrored as Nix option-type rejections.\n");
    Ok(out)
}
