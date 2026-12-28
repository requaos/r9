//! Desktop content on the store (T8.4): the base tree manifest, the shared
//! activation prologue, and the two desktop Nix configurations.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    nixcfg_parity::repo_root()
}

#[derive(Debug, Default)]
struct Entry {
    kind: String,
    fields: BTreeMap<String, String>,
}

fn parse_manifest(text: &str) -> Vec<Entry> {
    let mut entries = vec![Entry { kind: "root".to_owned(), fields: BTreeMap::new() }];
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(inner) = line.strip_prefix("[[").and_then(|l| l.strip_suffix("]]")) {
            entries.push(Entry { kind: inner.to_owned(), fields: BTreeMap::new() });
            continue;
        }
        if let Some((key, value)) = line.split_once(" = ") {
            let entry = entries.last_mut().expect("manifest entry");
            let value = value.trim().trim_matches('"').to_owned();
            entry.fields.insert(key.trim().to_owned(), value);
        }
    }
    entries
}

#[test]
fn desktop_base_manifest_is_the_early_boot_base_tree_plus_the_fifteen_fixtures() {
    let root = repo_root();
    let path = root.join("xtask/manifests/arm64/desktop-base.toml");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let entries = parse_manifest(&text);
    let files: BTreeMap<String, &Entry> = entries
        .iter()
        .filter(|e| e.kind == "file")
        .map(|e| (e.fields.get("path").cloned().unwrap_or_default(), e))
        .collect();
    let dirs: Vec<String> = entries
        .iter()
        .filter(|e| e.kind == "dir")
        .filter_map(|e| e.fields.get("path").cloned())
        .collect();

    assert_eq!(entries[0].fields.get("schema").map(String::as_str), Some("1"));
    assert_eq!(entries[0].fields.get("arch").map(String::as_str), Some("arm64"));
    assert_eq!(entries[0].fields.get("image").map(String::as_str), Some("desktop-base"));

    let expected_rust = [
        ("/arm64/init", "target/std/aarch64/init.elf"),
        ("/arm64/bin/rc", "target/std/aarch64/rc.elf"),
        ("/arm64/bin/r9-rebuild", "target/std/aarch64/r9-rebuild.elf"),
        ("/arm64/bin/bind", "target/std/aarch64/bind.elf"),
        ("/arm64/bin/cat", "target/std/aarch64/cat.elf"),
        ("/arm64/bin/test", "target/std/aarch64/coreutils.elf"),
        ("/arm64/bin/hsleep", "target/std/aarch64/coreutils.elf"),
        ("/arm64/bin/echo", "target/std/aarch64/echo.elf"),
        ("/arm64/bin/ramfs", "target/std/aarch64/ramfs.elf"),
    ];
    for (image_path, from) in expected_rust {
        let entry = files
            .get(image_path)
            .unwrap_or_else(|| panic!("desktop-base.toml missing base file {image_path}"));
        assert_eq!(entry.fields.get("source").map(String::as_str), Some("rust"), "{image_path}");
        assert_eq!(entry.fields.get("from").map(String::as_str), Some(from), "{image_path}");
        assert_eq!(entry.fields.get("mode").map(String::as_str), Some("0755"), "{image_path}");
    }
    for entry in entries.iter().filter(|e| e.kind == "file") {
        if entry.fields.get("source").map(String::as_str) == Some("rust") {
            let path = entry.fields.get("path").unwrap();
            assert!(
                expected_rust.iter().any(|(allowed, _)| allowed == path),
                "desktop-base.toml stages a store-provided program {path}"
            );
        }
    }

    let expected_workspace = [
        ("/adm/users", "xtask/fixtures/desktop/users", "0644"),
        ("/adm/timezone/local", "xtask/fixtures/root/adm/timezone/local", "0644"),
        ("/adm/mesh/login.keys", "xtask/fixtures/desktop/mesh/login.keys", "0644"),
        ("/adm/mesh/users", "xtask/fixtures/desktop/mesh/users", "0644"),
        ("/adm/mesh/users.sig", "xtask/fixtures/desktop/mesh/users.sig", "0644"),
        ("/adm/mesh/revoked.roar", "xtask/fixtures/desktop/mesh/revoked.roar", "0644"),
        ("/dev/mouse", "xtask/fixtures/desktop/mouse", "0666"),
        ("/lib/namespace", "xtask/fixtures/desktop/namespace.root-disk", "0644"),
        ("/lib/namespace.mesh", "xtask/fixtures/desktop/namespace.mesh", "0644"),
        ("/rc/bin/termrc", "xtask/fixtures/desktop/termrc", "0644"),
        ("/rc/bin/r9-bootstrap", "xtask/fixtures/root/build/aarch64/r9-bootstrap", "0755"),
        ("/rc/bin/cpurc", "xtask/fixtures/root/rc/launch-base/cpurc", "0755"),
        ("/rc/lib/rcmain", "xtask/fixtures/root/rc/lib/rcmain", "0644"),
        ("/sys/lib/plumb/basic", "xtask/fixtures/root/sys/lib/plumb/basic", "0644"),
        ("/sys/lib/plumb/fileaddr", "xtask/fixtures/root/sys/lib/plumb/fileaddr", "0644"),
        ("/usr/glenda/lib/mesh.vault", "xtask/fixtures/desktop/mesh/glenda.vault", "0600"),
        (
            "/usr/glenda/lib/6b70baddf63ae9a4bca00cba2ac9ef2758a7e95db2e0ab91b76a6b4162fe9b6f",
            "xtask/fixtures/desktop/mesh/6b70baddf63ae9a4bca00cba2ac9ef2758a7e95db2e0ab91b76a6b4162fe9b6f",
            "0400",
        ),
        ("/usr/glenda/lib/profile", "xtask/fixtures/desktop/profile", "0644"),
        ("/usr/glenda/lib/plumbing", "xtask/fixtures/root/usr/glenda/lib/plumbing", "0644"),
        ("/lib/font/bit/lucm/unicode.9.font", "xtask/fixtures/root/lib/font/bit/lucm/unicode.9.font", "0644"),
        ("/lib/font/bit/fixed/unicode.6x13.font", "xtask/fixtures/root/lib/font/bit/fixed/unicode.6x13.font", "0644"),
    ];
    for (image_path, from, mode) in expected_workspace {
        let entry = files
            .get(image_path)
            .unwrap_or_else(|| panic!("desktop-base.toml missing fixture {image_path}"));
        assert_eq!(entry.fields.get("source").map(String::as_str), Some("workspace"), "{image_path}");
        assert_eq!(entry.fields.get("from").map(String::as_str), Some(from), "{image_path}");
        assert_eq!(entry.fields.get("mode").map(String::as_str), Some(mode), "{image_path}");
        assert!(
            root.join(from).is_file(),
            "desktop-base.toml source {from} is missing from the repo"
        );
    }
    for entry in entries.iter().filter(|e| e.kind == "file") {
        if entry.fields.get("source").map(String::as_str) == Some("workspace") {
            let from = entry.fields.get("from").unwrap();
            assert!(
                from.starts_with("xtask/fixtures/"),
                "desktop-base.toml workspace source {from} is not a fixture"
            );
        }
    }
    for dir in [
        "/adm",
        "/adm/mesh",
        "/adm/timezone",
        "/arm64",
        "/arm64/bin",
        "/bin",
        "/dev",
        "/dev/draw",
        "/lib",
        "/mnt",
        "/mnt/acme",
        "/mnt/plumb",
        "/mnt/wsys",
        "/n",
        "/n/dom",
        "/proc",
        "/rc",
        "/rc/bin",
        "/rc/lib",
        "/srv",
        "/sys/lib/plumb",
        "/tmp",
        "/usr/glenda/lib",
    ] {
        assert!(dirs.iter().any(|d| d == dir), "desktop-base.toml missing dir {dir}");
    }
}

#[test]
fn desktop_base_namespace_remounts_boot_with_mrepl_for_fossil_roots() {
    let root = repo_root();
    let manifest = fs::read_to_string(root.join("xtask/manifests/arm64/desktop-base.toml"))
        .expect("read desktop-base.toml");
    let entries = parse_manifest(&manifest);
    let namespace = entries
        .iter()
        .find(|e| {
            e.kind == "file" && e.fields.get("path").map(String::as_str) == Some("/lib/namespace")
        })
        .expect("desktop-base.toml stages /lib/namespace");
    assert_eq!(
        namespace.fields.get("from").map(String::as_str),
        Some("xtask/fixtures/desktop/namespace.root-disk")
    );
    let staged = fs::read_to_string(root.join("xtask/fixtures/desktop/namespace.root-disk"))
        .expect("read the root-disk namespace fixture");
    let lines: Vec<&str> = staged.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    assert!(
        lines.contains(&"mount #s/boot /root"),
        "root-disk namespace must remount #s/boot with MREPL"
    );
    assert!(
        !lines.iter().any(|l| l.starts_with("mount -a #s/boot")),
        "root-disk namespace must not use MAFTER over the Fossil root"
    );
    assert!(
        !lines.iter().any(|l| l.starts_with("bind -a /root /")),
        "MAFTER would leave the initrd's empty /dev ahead of the Fossil root"
    );
    assert!(
        !lines.iter().any(|l| l.contains("/root/$cputype/bin") || l.contains("/root/rc/bin")),
        "after MBEFORE /, /root is the root disk's own empty /root dir"
    );
    for needed in [
        "bind -b /root /",
        "bind -a #c /dev",
        "bind #d /fd",
        "bind -c #e /env",
        "bind #p /proc",
        "bind -c #s /srv",
        "bind /$cputype/bin /bin",
        "bind -a /rc/bin /bin",
        "bind #i /dev/draw",
    ] {
        assert!(lines.contains(&needed), "root-disk namespace missing {needed}");
    }
    let at = |needle: &str| {
        lines
            .iter()
            .position(|l| *l == needle)
            .unwrap_or_else(|| panic!("root-disk namespace missing {needle}"))
    };
    assert!(
        at("mount #s/boot /root") < at("bind -b /root /")
            && at("bind -b /root /") < at("bind -a #c /dev")
            && at("bind -a #c /dev") < at("bind #i /dev/draw")
            && at("bind -b /root /") < at("bind /$cputype/bin /bin")
            && at("bind /$cputype/bin /bin") < at("bind -a /rc/bin /bin")
            && at("bind -a /rc/bin /bin") < at("bind #i /dev/draw"),
        "Fossil root must be the MBEFORE head of / before root paths are bound to /bin and devcons tails /dev"
    );

    // S-C retired the legacy paqfs desktop manifests and MAFTER namespace.
    assert!(
        !root.join("xtask/manifests/arm64/desktop.toml").exists(),
        "xtask/manifests/arm64/desktop.toml should be retired at S-C"
    );
    assert!(
        !root.join("xtask/manifests/arm64/desktop-evidence.toml").exists(),
        "xtask/manifests/arm64/desktop-evidence.toml should be retired at S-C"
    );
    assert!(
        !root.join("xtask/fixtures/desktop/namespace").exists(),
        "legacy paqfs xtask/fixtures/desktop/namespace should be retired at S-C"
    );
}

#[test]
fn activation_prologue_is_shared_by_both_sessions_and_desktop_session_is_unchanged() {
    let root = repo_root();
    let rcmain = fs::read_to_string(root.join("xtask/fixtures/root/rc/lib/rcmain"))
        .expect("read rcmain");
    assert!(rcmain.contains("fn r9_activate {"), "rcmain defines the shared prologue");
    for needle in [
        "/cfg/r9/current",
        "boot-activate",
        "r9-system: ready",
        "r9-system: FAIL",
        "/srv/r9-sup.ctl",
        "/proc/$r9_activate_pid/status",
        "-lt 120",
        "hsleep",
        "#c/time",
    ] {
        assert!(rcmain.contains(needle), "prologue missing {needle}");
    }

    let launch = fs::read_to_string(root.join("xtask/fixtures/root/rc/launch-base/termrc"))
        .expect("read launch-base termrc");
    assert!(launch.contains("r9_activate"), "launch-base termrc calls the prologue");
    assert!(
        !launch.contains("/bin/r9-rebuild boot-activate"),
        "only the prologue starts boot-activate"
    );
    assert!(launch.trim_end().ends_with("exec rc -i"), "launch-base termrc ends in rc -i");

    let desktop = fs::read_to_string(root.join("xtask/fixtures/desktop/termrc"))
        .expect("read desktop termrc");
    let config = fs::read_to_string(root.join("gates/nix/desktop.nix"))
        .expect("read desktop configuration");
    let prologue = desktop.find("r9_activate").expect("desktop termrc calls the prologue");
    let headless = desktop.find("desktop_autologin").expect("headless escape");
    let login = desktop.find("while (! fbcons").expect("fbcons");
    let user = desktop.find("user=`{cat '#c/hostowner'}").expect("hostowner");
    let netmgr = desktop.find("/bin/netmgr --auto").expect("post-login netmgr --auto");
    let rio = desktop.find("exec rio").expect("rio");
    assert!(prologue < headless && headless < login && login < user && user < netmgr && netmgr < rio);
    assert!(desktop.contains(">/tmp/netmgr.auto.log >[2=1] &"));
    for needle in [
        "plumbsrv=()",
        "mount $plumbsrv /mnt/plumb",
        "exec rio",
    ] {
        assert!(desktop.contains(needle), "desktop termrc lost {needle}");
    }
    for moved in [
        "factotum -s factotum",
        "ramfs -m /n/dom",
        "crlsync",
        "cpusrv",
        "bind '#i' /dev/draw",
        "ipconfig -D ether /net/ether0",
        "\nplumber\n",
    ] {
        assert!(!desktop.contains(moved), "desktop termrc still has {moved}");
    }
    assert!(!desktop.contains("r9-rebuild"), "desktop termrc uses the shared prologue");
    // D-33 step 2: the service namespace and daemons live in the generation.
    assert_eq!(config.matches("factotum -s factotum -m /mnt").count(), 1);
    let check = fs::read_to_string(root.join("gates/nix/desktop-a64-check.rc"))
        .expect("read gates/nix/desktop-a64-check.rc");
    for needle in [
        "srv=()",
        "units=audiomux,cpusrv,crlsync,plumber,rio,starship,webfs",
        "A2-BOOT1-OK",
        "A2-BOOT2-OK",
    ] {
        assert!(check.contains(needle), "check-a2.rc missing {needle}");
    }
    assert!(!check.contains("grep -q"), "check-a2.rc uses grep -q (coreutils grep has no -q)");
    for needle in [
        "ramfs -m /n/dom",
        "bind -a '#l' /net",
        "bind -a '#I' /net",
        "bind '#i/mouse' /dev/mouse",
        "ipconfig loopback",
        "ipconfig -D ether /net/ether0",
        "system.activationScripts",
    ] {
        assert!(config.contains(needle), "desktop.nix missing service setup: {needle}");
    }
}

fn nix_eval_json(root: &PathBuf, expr: &str) -> serde_json::Value {
    let output = std::process::Command::new("nix")
        .args([
            "eval",
            "--json",
            "--offline",
            "--impure",
            "--extra-experimental-features",
            "nix-command flakes",
            "--expr",
            expr,
        ])
        .current_dir(root)
        .output()
        .expect("spawn nix eval");
    assert!(
        output.status.success(),
        "nix eval failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("nix eval JSON")
}

#[test]
fn desktop_configuration_is_shared_and_evaluates_on_both_sides() {
    let root = repo_root();
    let desktop = fs::read_to_string(root.join("gates/nix/desktop.nix"))
        .expect("read gates/nix/desktop.nix");
    let a64_gate = fs::read_to_string(root.join("gates/nix/desktop-a64.nix"))
        .expect("read gates/nix/desktop-a64.nix");
    let a64 = fs::read_to_string(root.join("gates/nix/desktop-a64-node.nix"))
        .expect("read gates/nix/desktop-a64-node.nix");
    assert!(a64_gate.contains("node = ./desktop-a64-node.nix;"));
    assert!(a64_gate.contains("venue = {"));
    for field in [
        "series = \"desktop-a64\";",
        "passMarker = \"DESKTOP-A64-PASS\";",
        "accel = \"hvf\";",
        "smp = 4;",
        "gpu = \"2d\";",
        "gpuXres = 1024;",
        "gpuYres = 768;",
        "input = true;",
        "sound = true;",
        "display = \"none\";",
        "kernelParams = [ \"gpu_res=1024x768\" \"desktop_autologin=1\" ];",
        "boots = 2;",
        "persistRoot = true;",
        "imageBootstrap = true;",
        "imageSizeMiB = 8192;",
        "stageTimeout = 600;",
        "driver = ../aarch64/desktop-a64.tail;",
        "extraConfigs = {",
        "\"cfg/r9/configuration-gen2.nix\" = { module = ./desktop-a64-gen2-node.nix; };",
        "extraFiles = {",
        "\"cfg/r9/check-a2.rc\" = ./desktop-a64-check.rc;",
    ] {
        assert!(a64_gate.contains(field), "desktop-a64.nix venue missing {field}");
    }
    assert!(desktop.contains("services.desktop.enable = true"));
    assert!(desktop.contains("services.desktop.plumber.enable = true"));
    assert!(desktop.contains("services.desktop.plumber.rulesFiles = [ \"/usr/glenda/lib/plumbing\" ];"));
    assert!(desktop.contains("services.crlsync.enable = true"));
    assert!(desktop.contains("services.crlsync.keyFile = \"/adm/mesh/login.keys\";"));
    assert!(desktop.contains("services.crlsync.sources = [ \"r9=/adm/mesh\" ];"));
    assert!(desktop.contains("user = \"glenda\";"));
    assert!(desktop.contains("home = \"/usr/glenda\";"));
    assert!(desktop.contains("domain = \"r9\";"));
    assert!(desktop.contains("programs = {"));
    assert!(desktop.contains("rc.enable = true;"));
    assert!(desktop.contains("starship.enable = true;"));
    assert!(desktop.contains("\"r9-fonts\" \"r9-nerd-fonts\" \"r9-wallpapers\""));
    assert!(desktop.contains("kernelProfile = \"virtdesktop\";"));
    assert!(desktop.contains("method = \"fossil\";"));
    assert!(desktop.contains("device = \"#S/sdF0/data\";"));
    assert!(desktop.contains("budgetMiB = 128;"));
    assert!(a64.contains("imports = [ ./desktop.nix ];"));
    let assignments = a64
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#') && line.contains('=') && !line.starts_with("imports"))
        .count();
    assert_eq!(assignments, 2, "desktop-a64-node.nix sets two options only");

    let a64_path = root.join("gates/nix/desktop-a64-node.nix");
    let evaluated = r9_nixcfg::evaluate_node_config(
        &r9_nixcfg::StdFsLoader,
        a64_path.to_str().expect("path"),
        "aarch64",
    )
    .expect("desktop-a64-node.nix evaluates");
    let spec = &evaluated.spec;
    assert_eq!(spec.arch, r9_nixcfg::Arch::Aarch64);
    assert_eq!(spec.boot_activation.kernel_profile, "virtdesktop");
    assert_eq!(spec.boot_root.method, "fossil");
    assert_eq!(spec.boot_root.device.as_deref(), Some("#S/sdF0/data"));
    assert_eq!(spec.boot_root.budget_mib, 128);
    assert!(spec.services.desktop.enable);
    assert!(spec.programs.rc.enable);
    assert!(spec.programs.starship.enable);
    assert_eq!(
        spec.environment.source_trees,
        vec!["r9-fonts", "r9-nerd-fonts", "r9-wallpapers"]
    );
    for name in [
        "acme", "auxtools", "bar", "bind", "cat", "coreutils", "cpusrv", "crlsync", "domctl",
        "echo", "exportfs", "factotum", "fbcons", "games", "guitools", "init", "ipconfig", "ls",
        "migctl", "migd", "mount", "nettools", "paint", "plumb", "plumber", "r9-git",
        "r9-starship", "ramfs", "rc", "rio", "sam", "vwhois", "wc", "webfs",
    ] {
        assert!(
            spec.environment.system_packages.iter().any(|p| p == name),
            "desktop systemPackages missing {name}"
        );
    }
    assert!(spec.environment.system_packages.iter().any(|p| p == "audiomux"));
    // D-33 step 2: the desktop daemons run under the resident supervisor;
    // the package-less discover unit stays off.
    assert!(spec.services.desktop.plumber.enable);
    assert_eq!(spec.services.desktop.plumber.rules_files, vec!["/usr/glenda/lib/plumbing"]);
    assert!(spec.services.crlsync.enable);
    assert_eq!(spec.services.crlsync.key_file.as_deref(), Some("/adm/mesh/login.keys"));
    assert_eq!(spec.services.crlsync.sources, vec!["r9=/adm/mesh"]);
    assert_eq!(spec.environment.variables.get("user").map(String::as_str), Some("glenda"));
    assert_eq!(
        spec.environment.variables.get("home").map(String::as_str),
        Some("/usr/glenda")
    );
    assert_eq!(spec.domain, "r9");
    assert!(!spec.discover.enable);

    let lock = fs::read_to_string(root.join("gates/nixcfg/flake.lock")).expect("flake.lock");
    let lock: serde_json::Value = serde_json::from_str(&lock).expect("flake.lock JSON");
    let rev = lock["nodes"]["nixpkgs"]["locked"]["rev"].as_str().expect("nixpkgs rev");
    let fleet = root.join("nix/lib/eval-r9-fleet.nix");
    let expr = format!(
        "let nixpkgs = builtins.getFlake \"github:NixOS/nixpkgs/{rev}\"; \
         fleetLib = import {} {{ inherit (nixpkgs) lib; }}; \
         node = fleetLib.evalR9Node {{ module = {}; arch = \"aarch64\"; }}; \
         in node.spec",
        fleet.display(),
        a64_path.display()
    );
    let nix_spec = nix_eval_json(&root, &expr);
    let rust_spec: serde_json::Value =
        serde_json::from_str(&evaluated.spec.to_canonical_json()).expect("rust JSON");
    assert_eq!(nix_spec, rust_spec, "host Nix and r9-nixcfg desktop-a64 specs agree");

    // Contract 2 symmetry: desktop-x64-node.nix imports the same desktop.nix
    // with system.arch and boot.kernelProfile alone, and matches host Nix.
    let x64_path = root.join("gates/nix/desktop-x64-node.nix");
    let x64 = fs::read_to_string(&x64_path).expect("read gates/nix/desktop-x64-node.nix");
    assert!(x64.contains("imports = [ ./desktop.nix ];"));
    let x64_assignments = x64
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#') && line.contains('=') && !line.starts_with("imports"))
        .count();
    assert_eq!(x64_assignments, 2, "desktop-x64-node.nix sets two options only");
    let x64_eval = r9_nixcfg::evaluate_node_config(
        &r9_nixcfg::StdFsLoader,
        x64_path.to_str().expect("path"),
        "x86_64",
    )
    .expect("desktop-x64-node.nix evaluates");
    assert_eq!(x64_eval.spec.arch, r9_nixcfg::Arch::X86_64);
    assert_eq!(x64_eval.spec.boot_activation.kernel_profile, "q35desktop");
    assert_eq!(x64_eval.spec.environment.system_packages, spec.environment.system_packages);
    assert_eq!(x64_eval.spec.environment.source_trees, spec.environment.source_trees);
    let x64_expr = format!(
        "let nixpkgs = builtins.getFlake \"github:NixOS/nixpkgs/{rev}\"; \
         fleetLib = import {} {{ inherit (nixpkgs) lib; }}; \
         node = fleetLib.evalR9Node {{ module = {}; arch = \"x86_64\"; }}; \
         in node.spec",
        fleet.display(),
        x64_path.display()
    );
    let x64_nix_spec = nix_eval_json(&root, &x64_expr);
    let x64_rust_spec: serde_json::Value =
        serde_json::from_str(&x64_eval.spec.to_canonical_json()).expect("rust JSON");
    assert_eq!(x64_nix_spec, x64_rust_spec, "host Nix and r9-nixcfg desktop-x64 specs agree");
}

#[test]
fn sc_legacy_paqfs_desktop_and_boot_script_are_retired() {
    let root = repo_root();
    for retired in [
        "nix/gates/boot-r9-desktop.sh",
        "nix/gates/desktop-evidence.sh",
        "nix/gates/tests/test_t8_6_bridge.sh",
        "xtask/manifests/arm64/desktop.toml",
        "xtask/manifests/arm64/desktop-evidence.toml",
        "xtask/fixtures/desktop/evidence/overlay.toml",
        "xtask/fixtures/desktop/evidence/termrc",
        "xtask/fixtures/desktop/namespace",
    ] {
        assert!(!root.join(retired).exists(), "retired S-C artifact still exists: {retired}");
    }
    let flake = fs::read_to_string(root.join("flake.nix")).expect("read flake.nix");
    assert!(!flake.contains("boot-r9-desktop.sh"), "flake.nix still references boot-r9-desktop.sh");
    assert!(
        flake.contains("boot-r9-desktop = mkVmApp \"boot-r9-desktop\""),
        "flake.nix must alias boot-r9-desktop to r9-vm"
    );
    assert!(
        flake.contains("desktop-a64.nix") && flake.contains("desktop-x64.nix"),
        "flake.nix must wire boot-r9-desktop for both architectures"
    );
    assert!(
        root.join("nix/gates/tests/test_desktop_a64_launcher.sh").is_file(),
        "the desktop-a64 launcher pin is missing"
    );
    assert!(
        root.join("gates/aarch64/desktop-a64.tail").is_file(),
        "the desktop-a64 tail is missing"
    );
}
#[test]
fn desktop_startup_windows_host_nix_and_r9_nixcfg_agree() {
    let root = repo_root();
    let fixture = root.join("gates/nixcfg/fixtures/valid-desktop-startup-windows.nix");
    let evaluated = r9_nixcfg::evaluate_node_config(
        &r9_nixcfg::StdFsLoader,
        fixture.to_str().expect("fixture path"),
        "x86_64",
    )
    .expect("valid-desktop-startup-windows.nix evaluates");
    let lock = fs::read_to_string(root.join("gates/nixcfg/flake.lock")).expect("flake.lock");
    let lock: serde_json::Value = serde_json::from_str(&lock).expect("flake.lock JSON");
    let rev = lock["nodes"]["nixpkgs"]["locked"]["rev"].as_str().expect("nixpkgs rev");
    let fleet = root.join("nix/lib/eval-r9-fleet.nix");
    let expr = format!(
        "let nixpkgs = builtins.getFlake \"github:NixOS/nixpkgs/{rev}\"; \
         fleetLib = import {} {{ inherit (nixpkgs) lib; }}; \
         node = fleetLib.evalR9Node {{ module = {}; arch = \"x86_64\"; }}; \
         in node.spec",
        fleet.display(),
        fixture.display()
    );
    let nix_spec = nix_eval_json(&root, &expr);
    let rust_spec: serde_json::Value =
        serde_json::from_str(&evaluated.spec.to_canonical_json()).expect("rust JSON");
    assert_eq!(nix_spec, rust_spec, "host Nix and r9-nixcfg startup window specs agree");
    let windows = nix_spec["services"]["desktop"]["startupWindows"]
        .as_array()
        .expect("startupWindows array");
    assert_eq!(windows.len(), 5);
    assert_eq!(windows[2]["x"], "right+16384");
    assert_eq!(windows[3]["x"], -16384);
    assert_eq!(windows[3]["label"], serde_json::Value::Null);
}

#[test]
fn desktop_ornaments_host_nix_parity_and_enabled_desktop_cfg() {
    let root = repo_root();
    let fixture = root.join("gates/nixcfg/fixtures/valid-desktop-ornaments-enabled.nix");
    let evaluated = r9_nixcfg::evaluate_node_config(
        &r9_nixcfg::StdFsLoader,
        fixture.to_str().expect("fixture path"),
        "x86_64",
    )
    .expect("valid-desktop-ornaments-enabled.nix evaluates");
    let lock = fs::read_to_string(root.join("gates/nixcfg/flake.lock")).expect("flake.lock");
    let lock: serde_json::Value = serde_json::from_str(&lock).expect("flake.lock JSON");
    let rev = lock["nodes"]["nixpkgs"]["locked"]["rev"].as_str().expect("nixpkgs rev");
    let fleet = root.join("nix/lib/eval-r9-fleet.nix");
    let expr = format!(
        "let nixpkgs = builtins.getFlake \"github:NixOS/nixpkgs/{rev}\"; \
         fleetLib = import {} {{ inherit (nixpkgs) lib; }}; \
         node = fleetLib.evalR9Node {{ module = {}; arch = \"x86_64\"; }}; \
         in node.spec",
        fleet.display(),
        fixture.display()
    );
    let nix_spec = nix_eval_json(&root, &expr);
    let rust_spec: serde_json::Value =
        serde_json::from_str(&evaluated.spec.to_canonical_json()).expect("rust JSON");
    assert_eq!(nix_spec, rust_spec, "host Nix and r9-nixcfg ornament specs agree");
    assert_eq!(
        nix_spec["services"]["desktop"]["ornaments"],
        serde_json::json!({
            "defaultTheme": "pillars",
            "dwellDelayMs": 250,
            "enable": true,
            "growthTickMs": 50,
            "pillarFade": "smooth-alpha",
            "pillarLedges": "screen-bottom",
            "vineSway": true,
        })
    );

    let compiled =
        r9_rebuild::generation::compile_units(1, &evaluated).expect("ornament fixture compiles");
    let cfg = compiled.service_files.get("desktop.cfg").expect("desktop.cfg");
    let mut last = 0;
    for line in [
        "ornaments.defaultTheme=pillars\n",
        "ornaments.dwellDelayMs=250\n",
        "ornaments.enable=true\n",
        "ornaments.growthTickMs=50\n",
        "ornaments.pillarFade=smooth-alpha\n",
        "ornaments.pillarLedges=screen-bottom\n",
        "ornaments.vineSway=true\n",
    ] {
        let offset = cfg[last..]
            .find(line)
            .unwrap_or_else(|| panic!("desktop.cfg missing {line:?} in bytewise order\n{cfg}"));
        last += offset + line.len();
    }
    let decoded = r9_nixcfg::r9_desktop_config::decode(cfg.as_bytes()).expect("decode desktop.cfg");
    let reencoded = r9_nixcfg::r9_desktop_config::encode(&decoded).expect("re-encode");
    assert_eq!(reencoded, cfg.as_bytes(), "desktop.cfg roundtrip is byte-exact");

    let old_fixture = root.join("gates/nixcfg/fixtures/valid-desktop-modern.nix");
    let old = r9_nixcfg::evaluate_node_config(
        &r9_nixcfg::StdFsLoader,
        old_fixture.to_str().expect("fixture path"),
        "x86_64",
    )
    .expect("valid-desktop-modern.nix evaluates");
    let compiled_old =
        r9_rebuild::generation::compile_units(1, &old).expect("modern fixture compiles");
    let old_cfg = compiled_old.service_files.get("desktop.cfg").expect("desktop.cfg");
    assert!(
        !old_cfg.contains("ornaments."),
        "default ornaments must be omitted from pre-amendment fixtures\n{old_cfg}"
    );
}

#[test]
fn raspi4b_profile_startup_layout_matches_host_nix_and_emits_desktop_cfg() {
    let root = repo_root();
    let profile = root.join("nix/profiles/raspi4b.nix");
    let evaluated = r9_nixcfg::evaluate_node_config(
        &r9_nixcfg::StdFsLoader,
        profile.to_str().expect("profile path"),
        "aarch64",
    )
    .expect("nix/profiles/raspi4b.nix evaluates");
    let lock = fs::read_to_string(root.join("gates/nixcfg/flake.lock")).expect("flake.lock");
    let lock: serde_json::Value = serde_json::from_str(&lock).expect("flake.lock JSON");
    let rev = lock["nodes"]["nixpkgs"]["locked"]["rev"].as_str().expect("nixpkgs rev");
    let fleet = root.join("nix/lib/eval-r9-fleet.nix");
    let expr = format!(
        "let nixpkgs = builtins.getFlake \"github:NixOS/nixpkgs/{rev}\"; \
         fleetLib = import {} {{ inherit (nixpkgs) lib; }}; \
         node = fleetLib.evalR9Node {{ module = {}; arch = \"aarch64\"; }}; \
         in node.spec",
        fleet.display(),
        profile.display()
    );
    let nix_spec = nix_eval_json(&root, &expr);
    let rust_spec: serde_json::Value =
        serde_json::from_str(&evaluated.spec.to_canonical_json()).expect("rust JSON");
    assert_eq!(nix_spec, rust_spec, "host Nix and r9-nixcfg raspi4b specs agree");

    let windows = nix_spec["services"]["desktop"]["startupWindows"]
        .as_array()
        .expect("startupWindows array");
    let commands: Vec<&str> = windows
        .iter()
        .map(|window| window["command"].as_str().expect("command"))
        .collect();
    assert_eq!(commands, ["clock", "netmgr", "stats -lmg", "rc"]);
    assert_eq!(windows[0]["x"], "right");
    assert_eq!(windows[0]["y"], "top");
    assert_eq!(windows[0]["width"], 88);
    assert_eq!(windows[0]["height"], 88);
    assert_eq!(windows[1]["x"], "right-96");
    assert_eq!(windows[1]["width"], 240);
    assert_eq!(windows[1]["height"], 88);
    assert_eq!(windows[2]["x"], "left");
    assert_eq!(windows[2]["width"], "full-344");
    assert_eq!(windows[2]["height"], 88);
    assert_eq!(windows[3]["x"], "left");
    assert_eq!(windows[3]["y"], "top+96");
    assert_eq!(windows[3]["width"], "full");
    assert_eq!(windows[3]["height"], "full-96");
    assert_eq!(nix_spec["services"]["desktop"]["autoLaunch"], serde_json::json!([]));
    assert!(nix_spec["environment"]["systemPackages"]
        .as_array()
        .expect("packages")
        .iter()
        .any(|package| package == "netmgr"));

    // The Pi declares both wired and wireless interfaces for IPv4 DHCP and
    // per-NIC IPv6 SLAAC/RA, and the runtime consumer compiles them into a
    // generation hook rather than only projecting them into the spec.
    for name in ["ether0", "ether1"] {
        let iface = &nix_spec["networking"]["interfaces"][name];
        assert_eq!(iface["ipv4"], "dhcp", "{name} ipv4");
        assert_eq!(iface["ipv6LinkLocal"], true, "{name} ipv6");
    }
    let profile_text = fs::read_to_string(&profile).expect("read profile");
    assert!(!profile_text.contains("ipconfig -D"), "profile must not hardcode DHCP");
    assert!(profile_text.contains("networking = {"));
    let hooks = r9_rebuild::generation::compile_hooks(&evaluated.spec);
    let network_hook = hooks
        .iter()
        .find(|hook| hook.hook.name.as_deref() == Some("r9-network"))
        .expect("generated network hook");
    for line in [
        "/bin/ipconfig -L -6 -h raspi4b ether /net/ether0 >/tmp/ipconfig-ether0.log >[2=1] &",
        "/bin/ipconfig -L -6 -h raspi4b ether /net/ether1 >/tmp/ipconfig-ether1.log >[2=1] &",
    ] {
        assert!(network_hook.text.contains(line), "network hook missing {line:?}\n{}", network_hook.text);
    }

    let compiled = r9_rebuild::generation::compile_units(1, &evaluated)
        .expect("raspi4b profile compiles");
    let cfg = compiled.service_files.get("desktop.cfg").expect("desktop.cfg");
    let decoded = r9_nixcfg::r9_desktop_config::decode(cfg.as_bytes()).expect("decode desktop.cfg");
    assert_eq!(decoded.launch.startup_windows.len(), 4);
    assert!(decoded.launch.autolaunch.is_empty());
    for line in [
        "startupWindow=command=clock x=right y=top width=88 height=88 label=clock workspace=0\n",
        "startupWindow=command=netmgr x=right-96 y=top width=240 height=88 label=netmgr workspace=0\n",
        "startupWindow=command=stats%20-lmg x=left y=top width=full-344 height=88 label=stats workspace=0\n",
        "startupWindow=command=rc x=left y=top+96 width=full height=full-96 label=rc workspace=0\n",
    ] {
        assert!(cfg.contains(line), "desktop.cfg missing {line:?}\n{cfg}");
    }
    let reencoded = r9_nixcfg::r9_desktop_config::encode(&decoded).expect("re-encode");
    assert_eq!(reencoded, cfg.as_bytes(), "desktop.cfg roundtrip is byte-exact");
}

/// Item 2 (RED first): the desktop session's shell font must resolve to a
/// real Nerd Font face with descender rows, not the builtin 5x7 table (whose
/// 6x8 box has no eighth row: p drew as P, g as 9).
#[test]
fn the_desktop_session_resolves_to_a_real_font_face() {
    let root = repo_root();
    let node = root.join("gates/nix/desktop-a64-node.nix");
    let evaluated = r9_nixcfg::evaluate_node_config(
        &r9_nixcfg::StdFsLoader,
        node.to_str().expect("path"),
        "aarch64",
    )
    .expect("desktop-a64-node.nix evaluates");
    let resolved = r9_nixcfg::r9_desktop_config::resolve(&evaluated.spec.services.desktop.settings);
    assert!(
        matches!(
            &resolved.font,
            r9_nixcfg::r9_desktop_config::FontSpec::Ttf { path, fallback_paths, .. }
                if path == "/lib/font/ttf/HackNerdFontMono-Regular.ttf"
                    && fallback_paths.as_slice()
                        == ["/lib/font/ttf/DejaVuSansMNerdFontMono-Regular.ttf"]
        ),
        "the desktop session's shell font must resolve to the Nerd Fonts \
         /lib/font/ttf/HackNerdFontMono-Regular.ttf (fallback DejaVuSansM), not the builtin: {:?}",
        resolved.font
    );
}
