//! `r9pkgs` catalog, layer options, role auto-wiring and validation.

#![forbid(unsafe_code)]

use r9_nixcfg::{
    EvaluatedGeneration, MemoryLoader, NixCfgError, NodeSpec, emit_configuration_nix,
    evaluate_node_config, pkgs,
};

const ENTRY: &str = "/cfg/r9/configuration.nix";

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

fn eval(body: &str) -> Result<EvaluatedGeneration, NixCfgError> {
    let mut loader = MemoryLoader::new();
    loader.insert(ENTRY, node(body));
    evaluate_node_config(&loader, ENTRY, "x86_64")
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
        "stats",
        "bar",
        "paint",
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
        vec!["bar", "migctl", "migd", "paint", "r9-git", "stats", "vwhois", "webfs"]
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
        vec!["bar", "migctl", "migd", "r9-git", "stats"]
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
        "bar", "paint", "vwhois", "webfs",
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
