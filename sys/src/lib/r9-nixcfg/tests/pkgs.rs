//! `r9pkgs` catalog, layer options, role auto-wiring and validation.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use r9_nixcfg::{
    EvaluatedGeneration, MemoryLoader, NixCfgError, NodeSpec, emit_configuration_nix,
    evaluate_node_config, pkgs,
};

const ENTRY: &str = "/cfg/r9/configuration.nix";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .expect("repo root")
        .to_path_buf()
}

fn manifest_files(text: &str) -> Vec<BTreeMap<String, String>> {
    let mut entries = Vec::new();
    let mut current: Option<BTreeMap<String, String>> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line == "[[file]]" {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            current = Some(BTreeMap::new());
            continue;
        }
        if line.starts_with("[[") {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            continue;
        }
        let Some(entry) = current.as_mut() else { continue };
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(" = ") else { continue };
        entry.insert(key.trim().to_owned(), value.trim().trim_matches('"').to_owned());
    }
    if let Some(entry) = current.take() {
        entries.push(entry);
    }
    entries
}

fn manifest_entry<'a>(
    entries: &'a [BTreeMap<String, String>],
    path: &str,
) -> &'a BTreeMap<String, String> {
    entries
        .iter()
        .find(|entry| entry.get("path").is_some_and(|candidate| candidate == path))
        .unwrap_or_else(|| panic!("manifest missing entry {path}"))
}

fn node(body: &str) -> String {
    format!(
        r#"
{{ config, lib, ... }}:
{{
  networking = {{ sysname = "pkg01"; domain = "glenda.r9"; }};
  mesh.authority = {{ enable = true; mode = "standalone"; }};
  system.stateVersion = "2026.12";
{body}
}}
"#
    )
}

fn eval_arch(body: &str, arch: &str) -> Result<EvaluatedGeneration, NixCfgError> {
    let mut loader = MemoryLoader::new();
    loader.insert(ENTRY, node(body));
    evaluate_node_config(&loader, ENTRY, arch)
}

fn eval(body: &str) -> Result<EvaluatedGeneration, NixCfgError> {
    eval_arch(body, "x86_64")
}

fn spec(body: &str) -> NodeSpec {
    eval(body).unwrap_or_else(|err| panic!("evaluation failed: {err}")).spec
}

fn code(body: &str) -> &'static str {
    match eval(body) {
        Ok(_) => panic!("expected coded failure for {body}"),
        Err(err) => err.schema_code().unwrap_or_else(|| panic!("uncoded failure: {err}")),
    }
}

#[test]
fn catalog_has_required_names_and_guitools_aliases() {
    for name in [
        "migd",
        "migctl",
        "fossilsrv",
        "ventisrv",
        "r9-git",
        "r9-starship",
        "gfx05",
        "meshviz",
        "stats",
        "bar",
        "paint",
        "netmgr",
        "vwhois",
        "webfs",
        "audiomux",
        "chat-rs",
        "upas",
        "doctools",
        "r9-src",
        "libstd-r9-src",
        "r9-man",
        "r9-fonts",
        "r9-nerd-fonts",
        "r9-wallpapers",
    ] {
        assert!(pkgs::has_package(name), "missing {name}");
    }
    let starship = pkgs::lookup("r9-starship").unwrap();
    assert_eq!(starship.binary_crate, Some("r9-starship"));
    assert_eq!(starship.allowed_layers, &["system"]);
    assert_eq!(starship.bins, &["/<objtype>/bin/r9-starship", "/bin/starship"]);
    // GFX-05's program (plan 14-02's T7): one bin, by its own name.
    let gfx05 = pkgs::lookup("gfx05").unwrap();
    assert_eq!(gfx05.binary_crate, Some("gfx05"));
    assert_eq!(gfx05.allowed_layers, &["system"]);
    assert_eq!(gfx05.bins, &["/<objtype>/bin/gfx05"]);
    let meshviz = pkgs::lookup("meshviz").unwrap();
    assert_eq!(meshviz.binary_crate, Some("meshviz"));
    assert_eq!(meshviz.allowed_layers, &["system"]);
    assert_eq!(meshviz.bins, &["/<objtype>/bin/meshviz"]);
    assert!(pkgs::DESKTOP_SYSTEM_PACKAGES.contains(&"meshviz"));
    let meshviz_app = pkgs::lookup_auto_start_app("app.meshviz").unwrap();
    assert_eq!(meshviz_app.command, "meshviz");
    assert_eq!(meshviz_app.package, "meshviz");
    let nerd_fonts = pkgs::lookup("r9-nerd-fonts").unwrap();
    assert_eq!(nerd_fonts.binary_crate, None);
    assert_eq!(nerd_fonts.allowed_layers, &["source"]);
    assert!(nerd_fonts.bins.is_empty());
    for alias in pkgs::GUI_ALIAS_NAMES {
        assert_eq!(pkgs::lookup(alias).unwrap().binary_crate, Some("guitools"));
    }
    assert_eq!(pkgs::lookup("migd").unwrap().binary_crate, Some("migd"));
    let git = pkgs::lookup("r9-git").unwrap();
    assert_eq!(git.binary_crate, Some("r9-git"));
    assert_eq!(git.allowed_layers, &["system"]);
    assert_eq!(git.bins, &["/<objtype>/bin/r9-git", "/bin/git"]);
    assert!(pkgs::is_initrd_package("boot"));
    assert!(!pkgs::is_initrd_package("r9-src"));
    assert!(!pkgs::is_initrd_package("r9-rebuild"));
    assert!(pkgs::is_source_package("r9-src"));
    assert!(!pkgs::is_source_package("games"));
}

#[test]
fn default_packages_include_roles_and_sorted_normalization() {
    let spec = spec("");
    assert_eq!(spec.initrd.profile.as_str(), "local");
    assert_eq!(
        spec.initrd.packages,
        vec!["bind", "boot", "cat", "fossilsrv", "mount", "paqfs", "rc"]
    );
    assert!(spec.environment.system_packages.contains(&"migd".to_owned()));
    assert!(spec.environment.system_packages.contains(&"migctl".to_owned()));
    assert!(spec.environment.source_trees.is_empty());
    assert!(spec.pkg_index.is_none());
}

#[test]
fn initrd_profiles_extend_local_set() {
    let net = spec(r#"boot.initrd.profile = "net";"#);
    assert_eq!(net.initrd.profile.as_str(), "net");
    assert_eq!(
        net.initrd.packages,
        vec!["bind", "boot", "cat", "factotum", "fossilsrv", "ipconfig", "mount", "paqfs", "rc"]
    );
    let install = spec(r#"boot.initrd.profile = "install";"#);
    assert_eq!(install.initrd.profile.as_str(), "install");
    for name in ["boot", "fossilsrv", "inst", "r9-rebuild", "ramfs", "ventisrv"] {
        assert!(install.initrd.packages.contains(&name.to_owned()), "missing {name}");
    }
}

#[test]
fn module_argument_pkgs_supports_with_selection() {
    let spec = spec(
        r#"
        environment.systemPackages = with pkgs; [ migd migctl stats bar paint vwhois webfs ];
        "#,
    );
    assert_eq!(
        spec.environment.system_packages,
        vec![
            "bar", "beacon", "discover", "domd", "exportfs", "migctl", "migd", "paint", "r9-git",
            "stats", "vwhois", "webfs"
        ]
    );
    // The module argument is also bound when supplied by the fixture header.
    let mut loader = MemoryLoader::new();
    loader.insert(
        ENTRY,
        r#"
        { config, lib, pkgs, ... }:
        {
          networking = { sysname = "pkg02"; domain = "glenda.r9"; };
          mesh.authority.enable = true;
          environment.systemPackages = with pkgs; [ stats bar ];
          system.stateVersion = "2026.12";
        }
        "#,
    );
    let evaluated = evaluate_node_config(&loader, ENTRY, "x86_64").expect("config");
    assert_eq!(
        evaluated.spec.environment.system_packages,
        vec!["bar", "beacon", "discover", "domd", "exportfs", "migctl", "migd", "r9-git", "stats"]
    );
}

#[test]
fn role_auto_wiring_adds_migration_and_desktop_packages() {
    let spec = spec(
        r#"
        services.desktop.enable = true;
        services.cpu = { enable = true; migration.enable = true; };
        "#,
    );
    for name in [
        "migd", "migctl", "rio", "acme", "sam", "plumber", "stats", "clock", "winwatch", "colors",
        "bar", "paint", "netmgr", "vwhois", "webfs",
    ] {
        assert!(spec.environment.system_packages.contains(&name.to_owned()), "missing {name}");
    }
    assert_eq!(spec.environment.source_trees, vec!["r9-fonts"]);
}

#[test]
fn role_auto_wiring_adds_starship_and_nerd_fonts() {
    let starship = spec("programs.starship.enable = true;");
    assert_eq!(
        starship.environment.system_packages.iter().filter(|name| *name == "r9-starship").count(),
        1
    );
    assert!(starship.environment.source_trees.is_empty());

    let ttf = spec(
        r#"
        services.desktop.enable = true;
        services.desktop.shell.font = {
          source = "ttf";
          path = "/lib/font/ttf/JetBrainsMonoNerdFontMono-Regular.ttf";
        };
        "#,
    );
    assert_eq!(ttf.environment.source_trees, vec!["r9-fonts", "r9-nerd-fonts"]);
    assert!(!ttf.environment.system_packages.contains(&"r9-starship".to_owned()));

    let desktop_starship = spec(
        r#"
        services.desktop.enable = true;
        programs.starship.enable = true;
        "#,
    );
    assert_eq!(
        desktop_starship.environment.source_trees,
        vec!["r9-fonts", "r9-nerd-fonts"]
    );
    assert_eq!(
        desktop_starship
            .environment
            .system_packages
            .iter()
            .filter(|name| *name == "r9-starship")
            .count(),
        1
    );
}

#[test]
fn role_auto_wiring_adds_venti_and_fossil_servers() {
    let spec = spec(
        r#"
        services.venti = { enable = true; arenas = [ "/dev/a" ]; index = [ "/dev/i" ]; };
        services.fossil = { enable = true; partition = "/dev/f"; };
        "#,
    );
    assert!(spec.environment.system_packages.contains(&"ventisrv".to_owned()));
    assert!(spec.environment.system_packages.contains(&"fossilsrv".to_owned()));
    assert!(spec.initrd.packages.contains(&"fossilsrv".to_owned()));
}

#[test]
fn package_validation_codes_are_reported() {
    assert_eq!(code(r#"environment.systemPackages = [ "not-a-real-package" ];"#), "E_UNKNOWN_PKG");
    assert_eq!(code(r#"boot.initrd.packages = [ "boot" "rio" ];"#), "E_INITRD_FORBIDDEN_PKG");
    assert_eq!(code(r#"boot.initrd.packages = [ "guitools" ];"#), "E_INITRD_FORBIDDEN_PKG");
    assert_eq!(code(r#"environment.sourceTrees = [ "migd" ];"#), "E_SOURCE_TREE_INVALID_PKG");
    assert_eq!(code(r#"boot.initrd.packages = [ "rio" ];"#), "E_INITRD_FORBIDDEN_PKG");
    assert_eq!(code(r#"boot.initrd.packages = [ "fossilsrv" "paqfs" ];"#), "E_INITRD_MISSING_BOOT");
    assert_eq!(
        code(
            r#"
            boot.initrd.packages = [ "boot" "paqfs" ];
            services.fossil = { enable = true; partition = "/dev/f"; };
            "#
        ),
        "E_INITRD_MISSING_BOOT"
    );
}

#[test]
fn canonical_json_includes_packages_and_generation_changes() {
    let base = eval("").unwrap();
    let json = base.spec.to_canonical_json();
    assert!(json.contains(r#""boot":{"debug":"#));
    assert!(json.contains(r#""initrd":{"packages":"#));
    assert!(
        json.contains(r#""namespace":{"extraBinds":[]},"sourceTrees":[],"systemPackages":"#)
    );
    assert!(json.contains(r#""pkgIndex":null"#));

    let changed = [
        r#"environment.systemPackages = [ "rio" ];"#.to_owned(),
        r#"environment.sourceTrees = [ "r9-src" ];"#.to_owned(),
        r#"boot.initrd.profile = "net";"#.to_owned(),
        r#"system.pkgIndex = "/cfg/r9/pkgs.idx";"#.to_owned(),
    ];
    let mut digests = std::collections::BTreeSet::new();
    digests.insert(base.generation_blake3.clone());
    for body in changed {
        let evaluated = eval(&body).unwrap_or_else(|err| panic!("{body}: {err}"));
        assert!(digests.insert(evaluated.generation_blake3), "digest did not change for {body}");
    }
}

#[test]
fn emitter_round_trips_package_layers() {
    let body = r#"
        boot.initrd.profile = "net";
        boot.initrd.packages = [ "boot" "fossilsrv" "factotum" "ipconfig" "paqfs" "mount" "bind" "rc" "cat" ];
        environment.systemPackages = [ "migd" "migctl" "stats" "bar" "paint" "vwhois" "webfs" ];
        environment.sourceTrees = [ "r9-src" ];
        system.pkgIndex = "/cfg/r9/pkgs.idx";
    "#;
    let original = spec(body);
    let emitted = emit_configuration_nix(&original);
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/hardware.nix", "{ ... }: { }");
    loader.insert(ENTRY, &emitted);
    let reparsed = evaluate_node_config(&loader, ENTRY, "x86_64")
        .unwrap_or_else(|err| panic!("emitted config failed: {err}\n{emitted}"))
        .spec;
    assert_eq!(original, reparsed);
    assert_eq!(original.to_canonical_json(), reparsed.to_canonical_json());
}

#[test]
fn pkg_index_pubkey_projects_emits_and_changes_digest() {
    let pubkey = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
    let base = eval("").unwrap();
    assert!(base.spec.pkg_index_pubkey.is_none());
    let with_key = eval(&format!(r#"system.pkgIndexPubkey = "{pubkey}";"#)).unwrap();
    assert_eq!(with_key.spec.pkg_index_pubkey.as_deref(), Some(pubkey));
    assert_ne!(base.generation_blake3, with_key.generation_blake3);
    assert!(
        with_key
            .spec
            .to_canonical_json()
            .contains(&format!(r#""pkgIndexPubkey":"{pubkey}""#))
    );
    let emitted = emit_configuration_nix(&with_key.spec);
    assert!(emitted.contains(&format!("system.pkgIndexPubkey = \"{pubkey}\";")));
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/hardware.nix", "{ ... }: { }");
    loader.insert(ENTRY, &emitted);
    let reparsed = evaluate_node_config(&loader, ENTRY, "x86_64")
        .unwrap_or_else(|err| panic!("emitted config failed: {err}\n{emitted}"))
        .spec;
    assert_eq!(reparsed.pkg_index_pubkey.as_deref(), Some(pubkey));
}

#[test]
fn role_auto_wire_reconciled_relationships_close_discovery_dmz_and_beacons() {
    let selection = pkgs::RoleAutoWire {
        discover: true,
        mesh_authority: true,
        gpu: true,
        desktop: true,
        desktop_export_rio: true,
        audio_export_sink: true,
        audio_mux: true,
        dmz_web: true,
        dmz_enroll: true,
        dmz_edge: true,
        ..pkgs::RoleAutoWire::default()
    };
    let packages = pkgs::role_system_packages(&selection);
    for name in ["discover", "domd", "exportfs", "beacon", "dmz-web", "dmz-enroll", "dmz-edge", "audiomux"] {
        assert!(packages.iter().any(|item| item == name), "missing {name}");
    }
    assert!(!packages.iter().any(|item| item == "r9-infer"));
    let catalog = r9_nixcfg::pkgs::CATALOG;
    assert!(catalog.iter().any(|record| record.name == "domd"));
    assert!(catalog.iter().any(|record| record.name == "dmz-web"));
    let beacon = r9_nixcfg::pkgs::contributors_requiring_package("beacon");
    let ids: Vec<&str> = beacon.iter().map(|record| record.id).collect();
    for id in ["mesh-authority", "venti", "fossil", "cpu", "gpu", "desktop-export-rio", "audio-export"] {
        assert!(ids.contains(&id), "beacon missing {id}");
    }
    let nerd = r9_nixcfg::pkgs::contributors_requiring_source_tree("r9-nerd-fonts");
    let nerd_ids: Vec<&str> = nerd.iter().map(|record| record.id).collect();
    assert!(nerd_ids.contains(&"desktop-font-ttf"));
    assert!(nerd_ids.contains(&"programs-starship"));
}

#[test]
fn every_catalog_package_is_selectable_for_both_architectures_and_backed_by_real_crates() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .expect("repo root");
    let toolchain_only = ["rust-lld", "rustc", "rustc-llvm", "r9-build", "clang", "cargo"];
    let mut system_select = Vec::new();
    let mut source_select = Vec::new();
    for record in pkgs::CATALOG {
        if record.allowed_layers.contains(&"source") {
            source_select.push(record.name);
        } else {
            system_select.push(record.name);
        }
        if let Some(krate) = record.binary_crate
            && !toolchain_only.contains(&krate)
        {
            let manifest = root.join("sys/src/libstd_r9/examples").join(krate).join("Cargo.toml");
            assert!(
                manifest.is_file(),
                "catalog package '{}' points to missing crate {}",
                record.name,
                manifest.display()
            );
        }
    }

    // Verify all 39 guitools TOOLS are represented in r9pkgs.
    let guitools_lib =
        std::fs::read_to_string(root.join("sys/src/libstd_r9/examples/guitools/src/lib.rs"))
            .expect("read guitools/src/lib.rs");
    let start = guitools_lib.find("const TOOLS:").expect("guitools TOOLS");
    let body = &guitools_lib[start..];
    let open = body.find("&[").unwrap() + 2;
    let close = body[open..].find("];").unwrap() + open;
    for line in body[open..close].lines() {
        let code = line.split("//").next().unwrap_or("");
        let mut parts = code.split('"');
        parts.next();
        while let (Some(tool), _) = (parts.next(), parts.next()) {
            let record = pkgs::lookup(tool)
                .unwrap_or_else(|| panic!("guitools tool '{tool}' is missing from r9pkgs"));
            assert_eq!(record.binary_crate, Some("guitools"));
        }
    }

    // Verify standalone core userland programs and helper aliases are present.
    assert_eq!(pkgs::lookup("init").unwrap().bins, &["/<objtype>/init"]);
    for name in ["echo", "ls", "wc", "cpu", "import", "samterm"] {
        assert!(pkgs::has_package(name), "missing package {name}");
    }
    assert_eq!(
        pkgs::lookup("sam").unwrap().bins,
        &["/<objtype>/bin/sam", "/<objtype>/bin/aux/samterm"]
    );
    assert_eq!(
        pkgs::lookup("cpusrv").unwrap().bins,
        &["/<objtype>/bin/cpusrv", "/<objtype>/bin/cpu", "/<objtype>/bin/import"]
    );

    let sys_list = system_select
        .iter()
        .map(|name| format!("pkgs.\"{name}\""))
        .collect::<Vec<_>>()
        .join(" ");
    let src_list = source_select
        .iter()
        .map(|name| format!("pkgs.\"{name}\""))
        .collect::<Vec<_>>()
        .join(" ");
    let body = format!(
        "  environment.systemPackages = [ {sys_list} ];\n  environment.sourceTrees = [ {src_list} ];\n"
    );

    for arch in ["x86_64", "amd64", "aarch64", "arm64"] {
        let evaluated =
            eval_arch(&body, arch).unwrap_or_else(|err| panic!("arch {arch} failed: {err}"));
        for name in &system_select {
            assert!(
                evaluated.spec.environment.system_packages.iter().any(|p| p == name),
                "arch {arch}: systemPackages missing {name}"
            );
        }
        for name in &source_select {
            assert!(
                evaluated.spec.environment.source_trees.iter().any(|p| p == name),
                "arch {arch}: sourceTrees missing {name}"
            );
        }
    }
}

#[test]
fn desktop_configuration_provides_every_desktop_bin_on_both_arches() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .expect("repo root");
    for (node, arch, objtype) in [
        ("gates/nix/desktop-a64-node.nix", "aarch64", "arm64"),
        ("gates/nix/desktop-x64-node.nix", "x86_64", "amd64"),
    ] {
        let path = root.join(node);
        let evaluated = evaluate_node_config(
            &r9_nixcfg::StdFsLoader,
            path.to_str().expect("node path"),
            arch,
        )
        .unwrap_or_else(|e| panic!("{node}: {e}"));
        let mut provided = std::collections::BTreeSet::new();
        for pkg_name in &evaluated.spec.environment.system_packages {
            let record = pkgs::lookup(pkg_name)
                .unwrap_or_else(|| panic!("{node}: unknown catalog package {pkg_name}"));
            for bin in record.bins {
                let expanded = if let Some(rest) = bin.strip_prefix("/<objtype>") {
                    format!("/{objtype}{rest}")
                } else if bin.starts_with("/bin/") {
                    format!("/{objtype}{bin}")
                } else {
                    (*bin).to_owned()
                };
                provided.insert(expanded);
            }
        }
        assert!(provided.contains(&format!("/{objtype}/init")), "{node}: missing init");
        for required in [
            "acme", "audiomux", "aux/samterm", "auxtools", "bar", "bind", "cat", "clock",
            "coreutils", "cp", "cpu", "cpusrv", "crlsync", "domctl", "echo", "exportfs",
            "factotum", "fbcons", "games/catclock", "git", "grep", "guitools", "import",
            "ip/ipconfig", "ipconfig", "ls", "meshviz", "migctl", "migd", "mkdir", "mount", "mv", "netmgr",
            "nettools", "newns", "paint", "ping", "plumb", "plumber", "ps", "r9-git",
            "r9-starship", "ramfs", "rc", "rio", "rm", "sam", "session", "starship", "stats",
            "vwhois", "wc", "webfs",
        ] {
            let full = format!("/{objtype}/bin/{required}");
            assert!(provided.contains(&full), "{node}: missing catalog bin {full}");
        }
        assert_eq!(provided.len(), 286, "{node}: expected 286 desktop catalog bins");
    }
}

#[test]
fn desktop_remaining_names_are_bins_of_their_providing_packages() {
    let games = pkgs::lookup("games").unwrap();
    assert_eq!(games.binary_crate, Some("games"));
    assert!(!games.bins.contains(&"/<objtype>/bin/games"));
    for alias in [
        "4s", "5s", "ana", "blabs", "catclock", "festoon", "jukebox", "jukefs", "juggle", "life",
        "mahjongg", "memo", "mp3dec", "mp3enc", "playlistfs", "sokoban", "sudoku", "xs",
    ] {
        let bin = format!("/<objtype>/bin/games/{alias}");
        assert!(games.bins.contains(&bin.as_str()), "games bins missing {alias}");
        let record = pkgs::lookup(alias).unwrap_or_else(|| panic!("missing alias {alias}"));
        assert_eq!(record.binary_crate, Some("games"));
        assert_eq!(record.allowed_layers, &["system"]);
        assert_eq!(record.bins.len(), 1);
        assert_eq!(record.bins[0], bin);
    }
    let guitools = pkgs::lookup("guitools").unwrap();
    assert!(guitools.bins.contains(&"/<objtype>/bin/guitools"));
    let factotum = pkgs::lookup("factotum").unwrap();
    assert_eq!(factotum.bins, &["/<objtype>/bin/factotum", "/<objtype>/bin/session"]);
    let ipconfig = pkgs::lookup("ipconfig").unwrap();
    assert_eq!(ipconfig.bins, &["/<objtype>/bin/ip/ipconfig", "/<objtype>/bin/ipconfig"]);
}

#[test]
fn service_role_autowiring_covers_cpu_gpu_plumber_upas_cc_and_autoupgrade_on_both_arches() {
    let body = r#"
        system.autoUpgrade.enable = true;
        services.cpu.enable = true;
        services.gpu = { enable = true; inferDaemon.enable = true; };
        services.desktop.plumber.enable = true;
        services.upas.enable = true;
        services.ccAgent.enable = "always";
    "#;
    for arch in ["x86_64", "aarch64"] {
        let evaluated = eval_arch(body, arch).unwrap_or_else(|err| panic!("{arch}: {err}"));
        let pkgs = &evaluated.spec.environment.system_packages;
        for wanted in [
            "cpusrv",
            "exportfs",
            "beacon",
            "r9-infer",
            "plumber",
            "plumb",
            "upas",
            "upas-tools",
            "r9-cc",
            "r9-rebuild",
        ] {
            assert!(pkgs.iter().any(|p| p == wanted), "{arch}: missing auto-wired {wanted}");
        }
    }
}

#[test]
fn rexec_catalog_preserves_rx_rexexec_aliases_and_capability_bins() {
    let nettools = pkgs::lookup("nettools").unwrap();
    assert_eq!(nettools.binary_crate, Some("nettools"));
    assert_eq!(nettools.allowed_layers, &["system"]);
    for bin in [
        "/<objtype>/bin/nettools",
        "/<objtype>/bin/rx",
        "/<objtype>/bin/rexexec",
        "/<objtype>/bin/listen",
        "/<objtype>/bin/listen1",
    ] {
        assert!(nettools.bins.contains(&bin), "nettools bins missing {bin}");
        assert_eq!(
            pkgs::package_for_bin(&pkgs::normalized_bin(bin)).map(|record| record.name),
            Some("nettools"),
            "{bin} must resolve to nettools"
        );
    }

    let cpusrv = pkgs::lookup("cpusrv").unwrap();
    assert_eq!(cpusrv.binary_crate, Some("cpusrv"));
    assert_eq!(cpusrv.allowed_layers, &["system"]);
    for bin in ["/<objtype>/bin/cpusrv", "/<objtype>/bin/cpu", "/<objtype>/bin/import"] {
        assert!(cpusrv.bins.contains(&bin), "cpusrv bins missing {bin}");
        assert_eq!(
            pkgs::package_for_bin(&pkgs::normalized_bin(bin)).map(|record| record.name),
            Some("cpusrv"),
            "{bin} must resolve to cpusrv"
        );
    }

    let factotum = pkgs::lookup("factotum").unwrap();
    assert_eq!(factotum.binary_crate, Some("factotum"));
    assert_eq!(factotum.bins, &["/<objtype>/bin/factotum", "/<objtype>/bin/session"]);
    assert!(pkgs::is_initrd_package("factotum"));
    assert!(pkgs::allowed_in_layer("factotum", "system"));

    let nix = std::fs::read_to_string(repo_root().join("nix/pkgs/r9pkgs.nix"))
        .expect("read r9pkgs.nix");
    assert!(nix.contains("\"rx\" \"rexexec\""), "r9pkgs.nix must keep the rx/rexexec aliases");
    assert!(nix.contains("rexec_system_packages"), "r9pkgs.nix must expose rexec_system_packages");
}

#[test]
fn rexec_role_packages_are_disabled_by_default_and_stage_canonical_inputs() {
    assert_eq!(pkgs::REXEC_SYSTEM_PACKAGES, &["nettools", "cpusrv", "factotum"]);
    assert!(pkgs::rexec_system_packages(false).is_empty());
    assert_eq!(
        pkgs::rexec_system_packages(true),
        vec!["nettools", "cpusrv", "factotum"]
    );
    assert!(pkgs::role_system_packages(&pkgs::RoleAutoWire::default()).is_empty());
    assert!(
        pkgs::role_system_packages_with_rexec(&pkgs::RoleAutoWire::default(), false).is_empty()
    );
    assert_eq!(
        pkgs::role_system_packages_with_rexec(&pkgs::RoleAutoWire::default(), true),
        vec!["nettools", "cpusrv", "factotum"]
    );
    for name in pkgs::REXEC_SYSTEM_PACKAGES {
        assert!(pkgs::has_package(name), "rexec package {name} missing from catalog");
    }

    // The default configuration keeps rexec disabled and must not silently
    // stage the service packages that would open TCP 17009.
    let default = spec("");
    assert!(!default.services.rexec.enable);
    assert_eq!(default.services.rexec.listen_addr, "tcp!*!17009");
    assert!(default.environment.system_packages.contains(&"nettools".to_owned()));
    assert!(!default.environment.system_packages.contains(&"cpusrv".to_owned()));
    assert!(!default.environment.system_packages.contains(&"factotum".to_owned()));
    let emitted = emit_configuration_nix(&default);
    assert!(!emitted.contains("tcp!*!17009"), "default config must not emit rexec 17009 config");
}

#[test]
fn manifests_stage_canonical_rexec_factotum_and_export_binaries() {
    let root = repo_root();
    let cases: &[(&str, &str, &[(&str, &str)])] = &[
        (
            "xtask/manifests/amd64/chain.toml",
            "x86_64",
            &[
                ("/amd64/bin/rx", "nettools.elf"),
                ("/amd64/bin/rexexec", "nettools.elf"),
                ("/amd64/bin/listen", "nettools.elf"),
                ("/amd64/bin/listen1", "nettools.elf"),
                ("/amd64/bin/cpusrv", "cpusrv.elf"),
                ("/amd64/bin/exportfs", "exportfs.elf"),
                ("/amd64/bin/factotum", "factotum.elf"),
                ("/amd64/bin/session", "factotum.elf"),
            ],
        ),
        (
            "xtask/manifests/amd64/suite.toml",
            "x86_64",
            &[
                ("/amd64/bin/rx", "nettools.elf"),
                ("/amd64/bin/rexexec", "nettools.elf"),
                ("/amd64/bin/listen", "nettools.elf"),
                ("/amd64/bin/listen1", "nettools.elf"),
                ("/amd64/bin/cpusrv", "cpusrv.elf"),
                ("/amd64/bin/exportfs", "exportfs.elf"),
                ("/amd64/bin/factotum", "factotum.elf"),
                ("/amd64/bin/session", "factotum.elf"),
            ],
        ),
        (
            "xtask/manifests/amd64/cpu.toml",
            "x86_64",
            &[
                ("/amd64/bin/rx", "nettools.elf"),
                ("/amd64/bin/rexexec", "nettools.elf"),
                ("/amd64/bin/listen", "nettools.elf"),
                ("/amd64/bin/listen1", "nettools.elf"),
                ("/amd64/bin/cpusrv", "cpusrv.elf"),
                ("/amd64/bin/import", "cpusrv.elf"),
                ("/amd64/bin/factotum", "factotum.elf"),
                ("/amd64/bin/session", "factotum.elf"),
                ("/amd64/bin/exportfs", "exportfs.elf"),
            ],
        ),
        (
            "xtask/manifests/amd64/services.toml",
            "x86_64",
            &[
                ("/amd64/bin/rx", "nettools.elf"),
                ("/amd64/bin/rexexec", "nettools.elf"),
                ("/amd64/bin/listen", "nettools.elf"),
                ("/amd64/bin/listen1", "nettools.elf"),
                ("/amd64/bin/cpusrv", "cpusrv.elf"),
                ("/amd64/bin/cpu", "cpusrv.elf"),
                ("/amd64/bin/import", "cpusrv.elf"),
                ("/amd64/bin/factotum", "factotum.elf"),
                ("/amd64/bin/session", "factotum.elf"),
                ("/amd64/bin/exportfs", "exportfs.elf"),
            ],
        ),
        (
            "xtask/manifests/arm64/bootfs.toml",
            "aarch64",
            &[
                ("/arm64/bin/rx", "nettools.elf"),
                ("/arm64/bin/rexexec", "nettools.elf"),
                ("/arm64/bin/listen", "nettools.elf"),
                ("/arm64/bin/listen1", "nettools.elf"),
                ("/arm64/bin/cpusrv", "cpusrv.elf"),
                ("/arm64/bin/cpu", "cpusrv.elf"),
                ("/arm64/bin/import", "cpusrv.elf"),
                ("/arm64/bin/exportfs", "exportfs.elf"),
                ("/arm64/bin/factotum", "factotum.elf"),
                ("/arm64/bin/session", "factotum.elf"),
            ],
        ),
        (
            "xtask/manifests/arm64/suite.toml",
            "aarch64",
            &[
                ("/arm64/bin/rx", "nettools.elf"),
                ("/arm64/bin/rexexec", "nettools.elf"),
                ("/arm64/bin/listen", "nettools.elf"),
                ("/arm64/bin/listen1", "nettools.elf"),
                ("/arm64/bin/cpusrv", "cpusrv.elf"),
                ("/arm64/bin/cpu", "cpusrv.elf"),
                ("/arm64/bin/import", "cpusrv.elf"),
                ("/arm64/bin/exportfs", "exportfs.elf"),
                ("/arm64/bin/factotum", "factotum.elf"),
                ("/arm64/bin/session", "factotum.elf"),
            ],
        ),
    ];
    for (manifest, arch_dir, expected) in cases {
        let text = std::fs::read_to_string(root.join(manifest))
            .unwrap_or_else(|err| panic!("{manifest}: {err}"));
        let entries = manifest_files(&text);
        let mut paths = std::collections::BTreeSet::new();
        for entry in &entries {
            let path = entry.get("path").expect("manifest entry path");
            assert!(paths.insert(path.clone()), "{manifest}: duplicate file path {path}");
        }
        for (path, elf) in *expected {
            let entry = manifest_entry(&entries, path);
            assert_eq!(entry.get("source").map(String::as_str), Some("rust"), "{manifest}: {path}");
            assert_eq!(
                entry.get("from").map(String::as_str),
                Some(format!("target/std/{arch_dir}/{elf}").as_str()),
                "{manifest}: {path}"
            );
        }
        for forbidden in ["secret=", "password=", "psk=", "witness=", "private_key="] {
            assert!(!text.contains(forbidden), "{manifest} embeds forbidden secret syntax {forbidden}");
        }
    }
}

#[test]
fn canonical_publication_and_profile_inputs_are_staged_without_secrets() {
    let root = repo_root();
    let canonical = [
        ("/adm/mesh/login.keys", "xtask/fixtures/desktop/mesh/login.keys", "0644"),
        ("/adm/mesh/users", "xtask/fixtures/desktop/mesh/users", "0644"),
        ("/adm/mesh/users.sig", "xtask/fixtures/desktop/mesh/users.sig", "0644"),
        ("/adm/mesh/revoked.roar", "xtask/fixtures/desktop/mesh/revoked.roar", "0644"),
        ("/usr/glenda/lib/mesh.vault", "xtask/fixtures/desktop/mesh/glenda.vault", "0600"),
        (
            "/usr/glenda/lib/6b70baddf63ae9a4bca00cba2ac9ef2758a7e95db2e0ab91b76a6b4162fe9b6f",
            "xtask/fixtures/desktop/mesh/6b70baddf63ae9a4bca00cba2ac9ef2758a7e95db2e0ab91b76a6b4162fe9b6f",
            "0400",
        ),
        ("/usr/glenda/lib/profile", "xtask/fixtures/desktop/profile", "0644"),
    ];
    for manifest in [
        "xtask/manifests/amd64/desktop-base.toml",
        "xtask/manifests/arm64/desktop-base.toml",
    ] {
        let text = std::fs::read_to_string(root.join(manifest))
            .unwrap_or_else(|err| panic!("{manifest}: {err}"));
        let entries = manifest_files(&text);
        for (path, source, mode) in canonical {
            let entry = manifest_entry(&entries, path);
            assert_eq!(entry.get("source").map(String::as_str), Some("workspace"), "{manifest}: {path}");
            assert_eq!(entry.get("from").map(String::as_str), Some(source), "{manifest}: {path}");
            assert_eq!(entry.get("mode").map(String::as_str), Some(mode), "{manifest}: {path}");
            assert!(root.join(source).is_file(), "missing canonical fixture {source}");
        }
    }

    let nix = std::fs::read_to_string(root.join("nix/pkgs/r9pkgs.nix"))
        .expect("read r9pkgs.nix");
    for forbidden in [
        "secret=", "password=", "psk=", "witness=", "private_key=", "!priv", "!sign",
    ] {
        assert!(!nix.contains(forbidden), "r9pkgs.nix contains forbidden secret syntax {forbidden}");
    }
    let login_keys = std::fs::read_to_string(root.join("xtask/fixtures/desktop/mesh/login.keys"))
        .expect("read login.keys fixture");
    for forbidden in ["!priv", "!sign", "!psk", "password="] {
        assert!(!login_keys.contains(forbidden), "login.keys fixture exposes private secret syntax {forbidden}");
    }
}
