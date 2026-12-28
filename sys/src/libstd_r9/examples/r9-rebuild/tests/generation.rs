use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use r9_desktop_config::{
    CodecError, ColorRole, DesktopFile, LaunchMeta, RawDesktopSettings, decode, encode, validate,
};
use r9_nixcfg::schema::Arch;
use r9_nixcfg::{MemoryLoader, StdFsLoader, evaluate_node_config};
use r9_rebuild::generation::{
    BootEntry, GenerationError, GenerationRoot, MAX_SAFE_ARGV_LEN, UnitKind, compile_units,
    parse_manifest, serialize_manifest, synthesize_plan9_ini,
};
use r9_rebuild::supervisor::compute_reconcile_plan;

const ROOT_CA: &str = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";

fn configuration(gpu: bool) -> String {
    format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "desk"; domain = "glenda.r9"; }};
          mesh.authority = {{
            enable = true;
            mode = "standalone";
            rootCaPub = "{ROOT_CA}";
          }};
          boot.kernelParams = [ "baud=115200" "noswap" ];
          boot.nvram.partition = "/dev/nvme0n1/r9nvram";
          services.venti = {{
            enable = true;
            arenas = [ "/dev/nvme0n1/arenas0" ];
            index  = [ "/dev/nvme0n1/isect0" ];
          }};
          services.fossil = {{
            enable = true;
            partition = "/dev/nvme0n1/fossil";
          }};
          services.cpu.enable = true;
          services.gpu.enable = {gpu};
          system.stateVersion = "2026.12";
        }}
        "#
    )
}

fn evaluate(gpu: bool) -> r9_nixcfg::EvaluatedGeneration {
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", configuration(gpu));
    evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64").expect("valid config")
}

fn temp_root(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "r9-rebuild-gen-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn compilation_obeys_the_argv_bound_and_hides_generation_numbers() {
    let first = compile_units(41, &evaluate(false)).expect("compile 41");
    let second = compile_units(42, &evaluate(true)).expect("compile 42");

    for unit in first.units.iter().chain(&second.units) {
        assert!(unit.bin.len() <= MAX_SAFE_ARGV_LEN);
        assert!(unit.args.iter().all(|arg| arg.len() <= MAX_SAFE_ARGV_LEN));
        assert_eq!(unit.unit_hash.len(), 32);
    }

    let hashes = |compiled: &r9_rebuild::generation::CompiledGeneration| {
        compiled.units.iter().map(|unit| (unit.id.clone(), unit.unit_hash.clone())).collect::<BTreeMap<_, _>>()
    };
    let a = hashes(&first);
    let b = hashes(&second);
    for stable in ["discover", "venti", "beacon.venti", "fossil", "exportfs.cpu", "beacon.cpu"] {
        assert_eq!(a.get(stable), b.get(stable), "{stable} must not depend on gen number");
    }
    assert!(b.contains_key("beacon.gpu"));
    assert!(!a.contains_key("beacon.gpu"));

    let plan = compute_reconcile_plan(&first.units, &second.units).unwrap();
    assert!(plan.stopped.is_empty());
    assert!(plan.kept.contains(&"venti".to_owned()));
    assert!(plan.kept.contains(&"fossil".to_owned()));
    assert!(plan.started.iter().any(|unit| unit.id == "beacon.gpu"));

    let text = serialize_manifest(&second, &evaluate(true).spec);
    let parsed = parse_manifest(&text).expect("manifest parses");
    assert_eq!(parsed.gen_num, 42);
    assert_eq!(parsed.sysname, "desk");
    assert_eq!(parsed.arch, Arch::X86_64);
    assert_eq!(parsed.nvram, "/dev/nvme0n1/r9nvram");
    assert_eq!(parsed.kernel_params, vec!["baud=115200", "noswap"]);
    assert_eq!(parsed.digest, second.blake3_digest);
    assert_eq!(parsed.units, second.units);
}

#[test]
fn every_svc_file_is_a_deterministic_name_value_document() {
    let compiled = compile_units(1, &evaluate(false)).unwrap();
    let venti = compiled.service_files.get("venti.cfg").expect("venti.cfg");
    assert!(venti.contains("compression zstd:3"));
    assert!(venti.contains("arenas /dev/nvme0n1/arenas0"));
    let fossil = compiled.service_files.get("fossil.cfg").expect("fossil.cfg");
    assert!(fossil.contains("fsys main config /dev/nvme0n1/fossil"));
    assert!(fossil.contains("fsys main venti local"));

    // Real daemon invocation: ventisrv --dev <arena> --index <isect> --listen <addr>.
    let venti_unit = compiled.units.iter().find(|unit| unit.id == "venti").unwrap();
    assert_eq!(venti_unit.bin, "/bin/ventisrv");
    assert_eq!(venti_unit.args[0], "--dev");
    assert_eq!(venti_unit.args[1], "/dev/nvme0n1/arenas0");
    assert_eq!(venti_unit.args[2], "--index");
    assert_eq!(venti_unit.args[3], "/dev/nvme0n1/isect0");
    assert_eq!(venti_unit.args[4], "--listen");
    assert_eq!(venti_unit.args[5], "tcp!*!17034");
    assert!(venti_unit.args.iter().all(|arg| arg.len() <= 64));
}

#[test]
fn disk_writes_are_atomic_named_and_retained() {
    let root = temp_root("disk");
    fs::create_dir_all(root.join("n/9fat")).unwrap();
    let gens = GenerationRoot::new(&root);

    let first = gens.write_generation(&evaluate(false), true, 10).expect("gen 1");
    assert_eq!(first.gen_id, "gen-0001");
    let dir = gens.gen_path(1);
    for file in ["digest.blake3", "evaluated.nix", "service.manifest", "svc/venti.cfg", "svc/fossil.cfg"] {
        assert!(dir.join(file).is_file(), "{file} missing");
    }
    assert_eq!(
        fs::read_to_string(dir.join("digest.blake3")).unwrap().trim(),
        first.blake3_digest
    );

    let staged: Vec<_> = fs::read_dir(gens.generations_dir())
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains(".staging-"))
        .collect();
    assert!(staged.is_empty(), "staging directories must be renamed away");

    let second = gens.write_generation(&evaluate(true), true, 10).expect("gen 2");
    assert_eq!(second.gen_id, "gen-0002");
    assert_eq!(gens.list(), vec![1, 2]);
    gens.write_current(2).unwrap();
    assert_eq!(gens.read_current(), Some(2));

    let ini = fs::read_to_string(gens.plan9_ini_path()).unwrap();
    assert!(ini.contains("[menu]"));
    assert!(ini.contains("menuitem=gen0001"));
    assert!(ini.contains("menuitem=gen0002"));
    assert!(ini.contains("menudefault=gen0002,3"));
    assert!(ini.contains("bootfile=9pc64"));
    assert!(ini.contains("r9.generation=gen-0001"));
    assert!(ini.contains("r9.nvram=/dev/nvme0n1/r9nvram"));
    assert!(ini.contains("baud=115200"));

    assert_eq!(gens.rollback_target(None).unwrap(), 1);
    assert_eq!(gens.rollback_target(Some("gen-0001")).unwrap(), 1);
    assert!(matches!(
        gens.rollback_target(Some("gen-0002")).unwrap_err(),
        GenerationError::AlreadyCurrent(_)
    ));

    let third = gens.write_generation(&evaluate(false), true, 2).expect("gen 3");
    assert_eq!(third.gen_id, "gen-0003");
    assert_eq!(gens.list(), vec![2, 3]);
    assert!(!gens.gen_path(1).exists(), "retention prunes the oldest");
    assert!(gens.gen_path(2).exists(), "the rollback target is retained");
    assert!(gens.gen_path(3).exists(), "the newest is retained");

    assert!(matches!(
        gens.write_generation_numbered(3, &evaluate(false)).unwrap_err(),
        GenerationError::DuplicateGeneration(_)
    ));

    gens.write_current(3).unwrap();
    let info = gens.info();
    assert_eq!(info.len(), 2);
    assert!(info.iter().any(|entry| entry.gen_num == 3 && entry.current));

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn generation_info_and_manifest_round_trip_from_disk() {
    let root = temp_root("info");
    let gens = GenerationRoot::new(&root);
    let evaluated = evaluate(false);
    gens.write_generation(&evaluated, false, 10).unwrap();
    gens.write_current(1).unwrap();

    let manifest = gens.read_manifest(1).unwrap();
    assert_eq!(manifest.digest, evaluated.generation_blake3);
    assert_eq!(manifest.domain, "glenda.r9");
    assert_eq!(manifest.rootfs, None);
    assert!(!manifest.units.is_empty());

    let info = gens.info();
    assert_eq!(info.len(), 1);
    assert_eq!(info[0].gen_id, "gen-0001");
    assert!(info[0].current);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn boot_menu_synthesis_keeps_the_default_even_beyond_the_window() {
    let entries: Vec<BootEntry> = (1..=5)
        .map(|number| BootEntry {
            gen_num: number,
            sysname: "node".to_owned(),
            arch: if number % 2 == 0 { Arch::Aarch64 } else { Arch::X86_64 },
            nvram: "/dev/sdC0/r9nvram".to_owned(),
            rootfs: Some(format!("{:064x}", number)),
            kernel_params: vec!["console=0".to_owned()],
        })
        .collect();

    let ini = synthesize_plan9_ini(&entries, 2, 2);
    assert!(ini.contains("menuitem=gen0005"));
    assert!(ini.contains("menuitem=gen0004"));
    assert!(ini.contains("menuitem=gen0002"), "default is always listed");
    assert!(!ini.contains("menuitem=gen0001"));
    assert!(ini.contains("menudefault=gen0002,3"));
    assert!(ini.contains("[gen0004]"));
    assert!(ini.contains("bootfile=9virt64"));
    assert!(ini.contains("[gen0005]"));
    assert!(ini.contains("bootfile=9pc64"));
    assert!(ini.contains("r9.rootfs="));
    assert!(ini.contains("console=0"));
}

#[test]
fn missing_generation_and_bad_rollback_targets_are_reported() {
    let root = temp_root("missing");
    let gens = GenerationRoot::new(&root);
    assert_eq!(gens.list(), Vec::<u32>::new());
    assert!(matches!(
        gens.read_manifest(1).unwrap_err(),
        GenerationError::Io(_)
    ));
    assert!(matches!(
        gens.rollback_target(None).unwrap_err(),
        GenerationError::NoPreviousGeneration
    ));
    assert!(matches!(
        gens.rollback_target(Some("gen-0099")).unwrap_err(),
        GenerationError::UnknownGeneration(_)
    ));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn generation_root_normalises_an_empty_prefix_to_the_live_root() {
    let gens = GenerationRoot::new("");
    assert_eq!(gens.current_path(), Path::new("/cfg/r9/current"));
    assert_eq!(gens.generations_dir(), Path::new("/cfg/r9/generations"));
}

#[test]
fn argv_length_boundary_accepts_96_and_rejects_97() {
    use r9_rebuild::generation::{UnitKind, UnitSpec};
    use r9_rebuild::supervisor::validate_argv_bound;

    let ok_unit = UnitSpec {
        id: "ok".to_owned(),
        kind: UnitKind::Daemon,
        unit_hash: "0".repeat(32),
        bin: "/bin/ok".to_owned(),
        args: vec!["x".repeat(MAX_SAFE_ARGV_LEN)],
    };
    validate_argv_bound(&ok_unit).expect("96-byte arg is accepted");

    let bad_unit = UnitSpec {
        id: "too-long".to_owned(),
        kind: UnitKind::Daemon,
        unit_hash: "0".repeat(32),
        bin: "/bin/bad".to_owned(),
        args: vec!["x".repeat(MAX_SAFE_ARGV_LEN + 1)],
    };
    assert!(validate_argv_bound(&bad_unit).is_err(), "97-byte arg must be rejected");
}

fn desktop_evaluation() -> r9_nixcfg::EvaluatedGeneration {
    let mut loader = MemoryLoader::new();
    loader.insert(
        "/cfg/r9/configuration.nix",
        configuration(false).replace(
            "services.cpu.enable = true;",
            "services.cpu.enable = true; services.desktop.enable = true;",
        ),
    );
    let mut evaluated =
        evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64").expect("valid config");
    let raw = RawDesktopSettings {
        theme_preset: "dark".into(),
        theme_colors: [(ColorRole::FocusBorder, "#65D9BF".into())].into(),
        mouse_bindings: vec!["ctrl+right=button2".into(), "alt+left=button3".into()],
        background_image: Some("/lib/wall/100%.png".into()),
        ..RawDesktopSettings::default()
    };
    evaluated.spec.services.desktop.settings = validate(&raw).expect("valid settings");
    evaluated
}

fn desktop_file(evaluated: &r9_nixcfg::EvaluatedGeneration) -> DesktopFile {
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

#[test]
fn staged_desktop_cfg_is_the_encoded_v1_file() {
    let root = temp_root("desktop");
    let gens = GenerationRoot::new(&root);
    let evaluated = desktop_evaluation();
    let compiled = gens.write_generation_numbered(9_999, &evaluated).unwrap();
    let on_disk = fs::read(gens.gen_path(9_999).join("svc/desktop.cfg")).unwrap();
    let expected = encode(&desktop_file(&evaluated)).unwrap();
    assert_eq!(on_disk, expected);
    assert!(on_disk.starts_with(b"version=1\n"));
    assert!(String::from_utf8_lossy(&on_disk).contains("background.image=/lib/wall/100%25.png\n"));
    assert_eq!(decode(&on_disk).unwrap(), desktop_file(&evaluated));
    assert_eq!(compiled.service_files["desktop.cfg"].as_bytes(), expected.as_slice());

    let next = gens.write_generation_numbered(10_000, &evaluated).unwrap();
    let rio = |c: &r9_rebuild::generation::CompiledGeneration| {
        c.units.iter().find(|unit| unit.id == "rio").cloned().expect("rio unit")
    };
    assert_eq!(rio(&compiled).unit_hash, rio(&next).unit_hash);
    assert_eq!(rio(&next).args, ["-c", "/cfg/r9/generations/gen-10000/svc/desktop.cfg"]);
    assert_eq!(fs::read(gens.gen_path(10_000).join("svc/desktop.cfg")).unwrap(), on_disk);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn wheel_off_from_configuration_nix_reaches_desktop_cfg() {
    let staged = |extra: &str| {
        let mut loader = MemoryLoader::new();
        loader.insert(
            "/cfg/r9/configuration.nix",
            configuration(false).replace(
                "services.cpu.enable = true;",
                &format!("services.cpu.enable = true; services.desktop.enable = true; {extra}"),
            ),
        );
        let evaluated = evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64")
            .expect("valid config");
        compile_units(1, &evaluated).unwrap().service_files["desktop.cfg"].clone()
    };
    let on = staged("");
    let off = staged("services.desktop.input.scroll.wheel.enable = false;");
    assert!(!on.contains("wheel"), "{on}");
    assert_eq!(
        off,
        on.replace(
            "input.scroll.linesPerStep=1\n",
            "input.scroll.linesPerStep=1\ninput.scroll.wheel.enable=false\n"
        )
    );
    assert!(!decode(off.as_bytes()).unwrap().settings.scroll.wheel_enable);
}

fn fixture_evaluated(name: &str) -> r9_nixcfg::EvaluatedGeneration {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(5)
        .expect("repo root")
        .to_path_buf();
    let path = root.join("gates/nixcfg/fixtures").join(name);
    evaluate_node_config(&StdFsLoader, path.to_str().unwrap(), "x86_64")
        .unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn fixture_compiled(name: &str) -> r9_rebuild::generation::CompiledGeneration {
    let evaluated = fixture_evaluated(name);
    let compiled = compile_units(1, &evaluated).unwrap_or_else(|error| panic!("{name}: {error}"));
    for unit in &compiled.units {
        assert!(unit.bin.len() <= MAX_SAFE_ARGV_LEN, "{name}: {}", unit.id);
        assert!(
            unit.args.iter().all(|arg| arg.len() <= MAX_SAFE_ARGV_LEN),
            "{name}: {}",
            unit.id
        );
    }
    compiled
}

fn service_unit<'a>(
    compiled: &'a r9_rebuild::generation::CompiledGeneration,
    id: &str,
) -> &'a r9_rebuild::generation::UnitSpec {
    compiled.units.iter().find(|unit| unit.id == id).unwrap_or_else(|| panic!("missing unit {id}"))
}

#[test]
fn valid_fixtures_emit_real_service_units_and_config_files() {
    let storage = fixture_compiled("valid-boot-storage-full.nix");
    let venti = service_unit(&storage, "venti");
    assert_eq!(venti.bin, "/bin/ventisrv");
    assert_eq!(venti.args[0], "--dev");
    assert_eq!(venti.args[1], "/dev/sdF2/arenas0");
    assert_eq!(venti.args[2], "--index");
    assert_eq!(venti.args[3], "/dev/sdF1/isect0");
    assert_eq!(venti.args[4], "--listen");
    let fossil = service_unit(&storage, "fossil");
    assert_eq!(fossil.bin, "/bin/fossilsrv");
    assert_eq!(fossil.args[0], "--dev");
    assert_eq!(fossil.args[1], "#S/sdF0/data");
    assert!(fossil.args.windows(2).any(|pair| pair == ["--budget", "128"]));
    assert!(fossil.args.windows(2).any(|pair| pair == ["--index", "#S/sdF1/data"]));
    assert!(fossil.args.windows(2).any(|pair| pair == ["--rbac", "/adm/rbac/policy"]));
    assert!(fossil.args.windows(2).any(|pair| pair == ["--rbac-key", "/adm/rbac/key"]));
    assert!(fossil.args.windows(2).any(|pair| pair == ["--ctl", "/adm/ctl"]));
    let frag = storage.service_files.get("plan9.ini.frag").expect("plan9.ini.frag");
    assert!(frag.contains("bootargs=fossil!#S/sdF0/data!#S/sdF1/data"));
    assert!(frag.contains("fossilbudget=128"));
    assert!(frag.contains("smp=4"));
    assert!(frag.contains("console=both"));
    assert!(frag.contains("debug=proc,net"));

    let net = fixture_compiled("valid-net-time-env.nix");
    assert_eq!(net.service_files["timezone"], "America/New_York\n");
    assert_eq!(net.service_files["env.seed"], "PATH=/bin\nR9_PROFILE=prod\n");
    assert_eq!(net.service_files["namespace.extra"], "bind -b /usr /n/usr\n");

    let security = fixture_compiled("valid-sec-roads-mig.nix");
    assert_eq!(service_unit(&security, "roadssrv").bin, "/bin/roadssrv");
    assert_eq!(service_unit(&security, "enrollsrv").bin, "/bin/enrollsrv");
    let crlsync = service_unit(&security, "crlsync");
    assert_eq!(crlsync.bin, "/bin/crlsync");
    assert_eq!(
        crlsync.args,
        ["-i", "60", "-k", "/adm/mesh/login.keys", "/n/dom/acme.r9/revoked.roar"]
    );
    let migd = service_unit(&security, "migd");
    assert_eq!(migd.args, ["--serve", "--live", "--listen", "0.0.0.0:17039"]);
    assert!(security.service_files["plan9.ini.frag"].contains("meshscale=2"));

    let apps = fixture_compiled("valid-bar-webfs-upas.nix");
    let bar = service_unit(&apps, "bar");
    assert_eq!(bar.bin, "/bin/bar");
    assert!(bar.args.windows(2).any(|pair| pair == ["-p", "tl"]));
    assert!(bar.args.windows(2).any(|pair| pair == ["-s", " | "]));
    assert_eq!(service_unit(&apps, "plumber").bin, "/bin/plumber");
    assert!(apps.service_files["plumbing"].contains("include /sys/lib/plumb/basic"));
    assert!(apps.service_files["plumbing"].contains("type text -> plumb /bin/cat"));
    assert_eq!(service_unit(&apps, "fbcons").bin, "/bin/fbcons");
    let webfs = service_unit(&apps, "webfs");
    assert!(webfs.args.windows(2).any(|pair| pair == ["-m", "/mnt/web"]));
    assert!(webfs.args.windows(2).any(|pair| pair == ["-s", "webfs"]));
    assert!(webfs.args.windows(2).any(|pair| pair == ["-A", "r9-webfs/1.0"]));
    assert!(apps.service_files["upas.cfg"].contains("maildir=/mail/box"));
    assert_eq!(service_unit(&apps, "upas").bin, "/bin/upas");
    assert_eq!(service_unit(&apps, "upas-imap").bin, "/bin/upas");
    let mux = service_unit(&apps, "audiomux");
    assert_eq!(mux.bin, "/bin/audiomux");
    assert!(mux.args.contains(&"speed=48000".to_owned()));
    assert!(mux.args.contains(&"channels=2".to_owned()));
    assert_eq!(service_unit(&apps, "chat-rs").bin, "/bin/chat-rs");

    let git_users = fixture_compiled("valid-git-toolchain-users.nix");
    let git = &git_users.service_files["git.cfg"];
    assert!(git.contains("geometricFactor=4"));
    assert!(git.contains("packCacheMiB=32"));
    assert!(git.contains("defaultBranch=main"));
    assert!(git.contains("userName=Glenda"));
    assert!(git.contains("userEmail=glenda@r9.local"));
    assert!(git_users.service_files.contains_key("timezone"));
    assert!(git_users.service_files.contains_key("env.seed"));
    assert!(git_users.service_files.contains_key("namespace.extra"));
    assert_eq!(service_unit(&git_users, "discover").bin, "/bin/discover");
}

#[test]
fn desktop_cpusrv_unit_is_emitted_only_with_the_package() {
    let config = |packages: &str| {
        format!(
            r#"
            {{ ... }}:
            {{
              networking = {{ sysname = "desk"; domain = "r9"; }};
              mesh.authority.enable = true;
              services.desktop.enable = true;
              environment.systemPackages = [ {packages} ];
              system.stateVersion = "2026.12";
            }}
            "#
        )
    };
    let compile = |packages: &str| {
        let mut loader = MemoryLoader::new();
        loader.insert("/cfg/r9/configuration.nix", &config(packages));
        let evaluated =
            evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "aarch64").unwrap();
        compile_units(1, &evaluated).unwrap()
    };
    let with = compile("\"cpusrv\"");
    let unit = service_unit(&with, "cpusrv");
    assert_eq!(unit.bin, "/bin/cpusrv");
    assert_eq!(
        unit.args,
        ["serve", "addr=0.0.0.0:17010", "dom=r9", "factotum_rpc=/mnt/factotum/rpc"]
    );
    let without = compile("");
    assert!(!without.units.iter().any(|unit| unit.id == "cpusrv"));
}

#[test]
fn oversized_desktop_cfg_is_a_generation_error() {
    let mut evaluated = desktop_evaluation();
    evaluated.spec.services.desktop.auto_launch = vec!["a".repeat(1024); 64];
    assert_eq!(
        compile_units(1, &evaluated).unwrap_err(),
        GenerationError::DesktopConfig(CodecError::TooLarge)
    );
}

#[test]
fn disabled_desktop_stages_no_desktop_cfg() {
    let root = temp_root("nodesktop");
    let gens = GenerationRoot::new(&root);
    let mut evaluated = desktop_evaluation();
    evaluated.spec.services.desktop.enable = false;
    let compiled = gens.write_generation_numbered(1, &evaluated).unwrap();
    assert!(!compiled.units.iter().any(|unit| unit.id == "rio"));
    assert!(!gens.gen_path(1).join("svc/desktop.cfg").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rc_cfg_matches_the_canonical_rc_config_format() {
    let compiled = fixture_compiled("valid-programs-rc-starship.nix");
    let expected = "\
autosuggest.enable = true
autosuggest.sources = [ \"completion\" \"history\" ]
completions.dirs = [ \"/lib/rc/completions\" \"/usr/glenda/lib/rc/completions\" ]
completions.enable = true
completions.menu = false
enable = true
history.enable = true
history.ignoreDuplicates = false
history.ignoreSpace = false
history.maxEntries = 20000
history.path = \"/usr/glenda/lib/rc_history\"
lineEditor = \"raw\"
syntaxHighlight.enable = true
syntaxHighlight.colors.commandValid = \"#7aa2f7\"
syntaxHighlight.colors.keyword = \"#bb9af7\"
syntaxHighlight.colors.menuSelectedBg = \"#1a1b26\"
trueColor = true
";
    assert_eq!(compiled.service_files["rc.cfg"], expected);

    let defaults = fixture_compiled("valid-starship-desktop.nix");
    let expected_defaults = "\
autosuggest.enable = true
autosuggest.sources = [ \"history\" \"completion\" ]
completions.dirs = [ \"/lib/rc/completions\" ]
completions.enable = true
completions.menu = true
enable = true
history.enable = true
history.ignoreDuplicates = true
history.ignoreSpace = true
history.maxEntries = 10000
history.path = null
lineEditor = \"auto\"
syntaxHighlight.enable = true
trueColor = true
";
    assert_eq!(defaults.service_files["rc.cfg"], expected_defaults);

    let mut rc_off = fixture_evaluated("valid-programs-rc-starship.nix");
    rc_off.spec.programs.rc.enable = false;
    let compiled = compile_units(1, &rc_off).unwrap();
    assert!(!compiled.service_files.contains_key("rc.cfg"));
    assert!(compiled.service_files.contains_key("starship.toml"));

    let mut escaped = fixture_evaluated("valid-programs-rc-starship.nix");
    escaped.spec.programs.rc.syntax_highlight.colors.menu_selected_fg = Some("#ABCDEF".to_owned());
    escaped.spec.programs.rc.history.path = Some("/tmp/a\"b\\c".to_owned());
    let compiled = compile_units(1, &escaped).unwrap();
    let rc = &compiled.service_files["rc.cfg"];
    assert!(rc.contains("syntaxHighlight.colors.menuSelectedFg = \"#abcdef\""), "{rc}");
    assert!(rc.contains("history.path = \"/tmp/a\\\"b\\\\c\""), "{rc}");
}

#[test]
fn starship_toml_is_deterministic_and_parses_cleanly() {
    let evaluated = fixture_evaluated("valid-programs-rc-starship.nix");
    let compiled = compile_units(41, &evaluated).unwrap();
    let expected = "\
add_newline = false
command_timeout = 400
format = \"$username$hostname$directory$git_branch$character\"
palette = \"r9dark\"
preset = \"gruvbox-rainbow\"
right_format = \"$time\"

[character]
error_symbol = \"[>](bold fg:coral) \"
format = \"[$symbol]($style)\"
success_symbol = \"[>](bold fg:teal) \"

[cmd_duration]
format = \"took $duration\"
min_time = 1500
show_milliseconds = true
style = \"fg:slate\"

[custom.hello]
command = \"echo hi\"
disabled = false
format = \"[$symbol]($style)\"
style = \"bold blue\"
symbol = \"H\"
when = \"true\"

[directory]
format = \"[$path]($style)\"
home_symbol = \"~\"
read_only = true
read_only_style = \"fg:coral\"
style = \"bold fg:teal\"
truncate_to_repo = false
truncation_length = 4
truncation_symbol = \".../\"

[directory.substitutions]
Documents = \"docs\"
Projects = \"proj\"

[env_var.R9_TEST]
disabled = false
format = \"[$symbol$value]($style)\"
style = \"bold green\"
symbol = \"!\"
variable = \"R9_TEST\"

[git_branch]
format = \"($symbol$branch)\"
only_attached = true
style = \"bold fg:#bb9af7\"
symbol = \"git:\"
truncation_length = 16

[git_status]
ahead = \"^\"
behind = \"v\"
conflicted = \"x\"
deleted = \"D\"
diverged = \"<>\"
format = \"$all_status\"
modified = \"!\"
renamed = \">\"
staged = \"+\"
stashed = \"$\"
style = \"fg:coral\"
untracked = \"?\"

[hostname]
format = \"[$hostname]($style)\"
ssh_only = false
style = \"fg:slate\"
trim_at = 8

[jobs]
format = \"[$symbol]($style)\"
style = \"fg:teal\"
symbol = \"&\"
threshold = 3

[memory_usage]
disabled = true
format = \"[$symbol$percentage]($style)\"
style = \"fg:coral\"
symbol = \"M\"
threshold = 80

[nix_shell]
format = \"[$symbol$state]($style)\"
impure_msg = \"impure\"
pure_msg = \"pure\"
style = \"fg:slate\"
symbol = \"N\"

[palettes.r9dark]
coral = \"#ff796c\"
slate = \"#8297ab\"
teal = \"#65c5bb\"

[r9_generation]
format = \"[$symbol$generation]($style)\"
style = \"fg:slate\"
symbol = \"G\"

[r9_mesh]
format = \"[$symbol$domain]($style)\"
style = \"fg:teal\"
symbol = \"C\"

[rust]
detect_extensions = [\"rs\", \"rlib\"]
detect_files = [\"Cargo.toml\", \"rust-toolchain.toml\"]
format = \"[$symbol$version]($style)\"
style = \"fg:coral\"
symbol = \"R\"

[status]
format = \"[$status]($style)\"
map_symbol = true
style = \"fg:coral\"
symbol = \"x\"

[time]
format = \"[$time]($style)\"
style = \"fg:slate\"
time_format = \"%H:%M\"
use_12hr = true

[username]
format = \"[$user]($style)\"
show_always = true
style_root = \"fg:coral\"
style_user = \"fg:teal\"

[custom.extra]
command = \"echo hi\"
";
    let toml = &compiled.service_files["starship.toml"];
    assert_eq!(toml, expected);
    let second = compile_units(42, &evaluated).unwrap();
    assert_eq!(second.service_files, compiled.service_files);
    assert_eq!(second.service_files["starship.toml"], *toml);

    let (config, preset) =
        r9_starship::config_from_text(toml, Some("starship.toml")).expect("starship.toml parses");
    assert_eq!(preset.as_deref(), Some("gruvbox-rainbow"));
    assert_eq!(config.format(), Some("$username$hostname$directory$git_branch$character"));
    assert_eq!(config.right_format(), Some("$time"));
    assert!(!config.add_newline());
    assert_eq!(config.command_timeout(), 400);
    assert_eq!(config.palette(), Some("r9dark"));

    let palette = config.palette_colors("r9dark").expect("r9dark palette");
    assert_eq!(palette.get("coral").and_then(|v| v.as_str()), Some("#ff796c"));
    assert_eq!(palette.get("slate").and_then(|v| v.as_str()), Some("#8297ab"));
    assert_eq!(palette.get("teal").and_then(|v| v.as_str()), Some("#65c5bb"));

    let directory = config.table("directory").expect("directory table");
    assert_eq!(directory.get("truncation_length").and_then(|v| v.as_i64()), Some(4));
    assert_eq!(directory.get("style").and_then(|v| v.as_str()), Some("bold fg:teal"));
    assert_eq!(directory.get("truncate_to_repo").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(directory.get("read_only").and_then(|v| v.as_bool()), Some(true));
    let substitutions = directory
        .get("substitutions")
        .and_then(|v| v.as_table())
        .expect("directory.substitutions");
    assert_eq!(substitutions.get("Documents").and_then(|v| v.as_str()), Some("docs"));
    assert_eq!(substitutions.get("Projects").and_then(|v| v.as_str()), Some("proj"));

    let character = config.table("character").expect("character table");
    assert_eq!(
        character.get("success_symbol").and_then(|v| v.as_str()),
        Some("[>](bold fg:teal) ")
    );
    assert_eq!(
        character.get("error_symbol").and_then(|v| v.as_str()),
        Some("[>](bold fg:coral) ")
    );

    let git_branch = config.table("git_branch").expect("git_branch table");
    assert_eq!(git_branch.get("symbol").and_then(|v| v.as_str()), Some("git:"));
    assert_eq!(git_branch.get("truncation_length").and_then(|v| v.as_i64()), Some(16));

    let env_var = config
        .table("env_var")
        .and_then(|tables| tables.get("R9_TEST"))
        .and_then(|v| v.as_table())
        .expect("env_var.R9_TEST");
    assert_eq!(env_var.get("variable").and_then(|v| v.as_str()), Some("R9_TEST"));
    assert_eq!(env_var.get("symbol").and_then(|v| v.as_str()), Some("!"));
    assert_eq!(env_var.get("disabled").and_then(|v| v.as_bool()), Some(false));

    let custom = config.table("custom").expect("custom table");
    let hello = custom.get("hello").and_then(|v| v.as_table()).expect("custom.hello");
    assert_eq!(hello.get("command").and_then(|v| v.as_str()), Some("echo hi"));
    assert_eq!(hello.get("when").and_then(|v| v.as_str()), Some("true"));
    let extra = custom.get("extra").and_then(|v| v.as_table()).expect("custom.extra");
    assert_eq!(extra.get("command").and_then(|v| v.as_str()), Some("echo hi"));
}

#[test]
fn starship_toml_escapes_strings_and_omits_defaults() {
    let mut evaluated = fixture_evaluated("valid-starship-desktop.nix");
    let tricky = "line\n\t\"quoted\" \\ \u{263A}";
    evaluated.spec.programs.starship.settings.format = Some(tricky.to_owned());
    let compiled = compile_units(1, &evaluated).unwrap();
    let toml = &compiled.service_files["starship.toml"];
    assert!(toml.contains("format = \"line\\n\\t\\\"quoted\\\" \\\\ \u{263A}\""), "{toml}");
    assert!(!toml.contains("add_newline"), "{toml}");
    assert!(!toml.contains("command_timeout"), "{toml}");
    let (config, _) =
        r9_starship::config_from_text(toml, Some("starship.toml")).expect("escaped toml parses");
    assert_eq!(config.format(), Some(tricky));
}

#[test]
fn starship_daemon_mode_emits_warm_service_unit_and_auto_glue() {
    let compiled = fixture_compiled("valid-starship-desktop.nix");
    let unit = service_unit(&compiled, "starship");
    assert_eq!(unit.kind, UnitKind::Daemon);
    assert_eq!(unit.bin, "/bin/starship");
    assert_eq!(
        unit.args,
        ["--daemon", "-c", "/cfg/r9/generations/gen-0001/svc/starship.toml"]
    );
    assert!(unit.args.iter().all(|arg| arg.len() <= MAX_SAFE_ARGV_LEN));
    assert!(unit.args[2].len() <= MAX_SAFE_ARGV_LEN);

    let toml = &compiled.service_files["starship.toml"];
    let (config, _) = r9_starship::config_from_text(toml, Some("starship.toml"))
        .expect("default starship.toml parses");
    assert!(config.format().is_none(), "default settings must not override the preset");
    assert!(config.add_newline());
    assert_eq!(config.command_timeout(), 500);
    assert_eq!(compiled.service_files["env.seed"], "COLORTERM=truecolor\n");

    let script = &compiled.service_files["starship.rc"];
    assert_eq!(*script, r9_starship::init_rc_script(r9_starship::RcMode::Auto));
    assert!(script.contains("fn prompt"));
    assert!(script.contains("/srv/starship"));
    assert!(script.contains("/bin/starship prompt --status=$status --cmd-duration=$r9_cmd_ms"));

    let evaluated = fixture_evaluated("valid-starship-desktop.nix");
    let first = compile_units(41, &evaluated).unwrap();
    let second = compile_units(42, &evaluated).unwrap();
    assert_eq!(first.service_files, second.service_files);
    assert_eq!(first.service_files["starship.toml"], second.service_files["starship.toml"]);
    assert_eq!(service_unit(&first, "starship").unit_hash, service_unit(&second, "starship").unit_hash);
    assert_eq!(
        service_unit(&second, "starship").args,
        ["--daemon", "-c", "/cfg/r9/generations/gen-0042/svc/starship.toml"]
    );

    let mut changed = fixture_evaluated("valid-starship-desktop.nix");
    changed.spec.programs.starship.settings.format = Some("$directory".to_owned());
    let changed = compile_units(1, &changed).unwrap();
    assert_ne!(
        service_unit(&changed, "starship").unit_hash,
        service_unit(&compiled, "starship").unit_hash
    );
}

#[test]
fn starship_oneshot_mode_emits_config_and_rc_without_unit() {
    let compiled = fixture_compiled("valid-programs-rc-starship.nix");
    assert!(!compiled.units.iter().any(|unit| unit.id == "starship"));
    assert!(compiled.service_files.contains_key("starship.toml"));
    let script = &compiled.service_files["starship.rc"];
    assert_eq!(*script, r9_starship::init_rc_script(r9_starship::RcMode::Oneshot));
    assert!(script.contains("fn prompt"));
    assert!(script.contains("/bin/starship prompt --status=$status --cmd-duration=$r9_cmd_ms"));
    assert!(!script.contains("/srv/starship"));
    assert_eq!(
        compiled.service_files["env.seed"],
        "STARSHIP_CONFIG=/usr/glenda/lib/starship.toml\n"
    );
}

#[test]
fn disabled_programs_emit_no_files_units_or_env() {
    let mut rc_off = fixture_evaluated("valid-programs-rc-starship.nix");
    rc_off.spec.programs.rc.enable = false;
    let compiled = compile_units(1, &rc_off).unwrap();
    assert!(!compiled.service_files.contains_key("rc.cfg"));
    assert!(compiled.service_files.contains_key("starship.toml"));

    let mut starship_off = fixture_evaluated("valid-programs-rc-starship.nix");
    starship_off.spec.programs.starship.enable = false;
    let compiled = compile_units(1, &starship_off).unwrap();
    assert!(compiled.service_files.contains_key("rc.cfg"));
    assert!(!compiled.service_files.contains_key("starship.toml"));
    assert!(!compiled.service_files.contains_key("starship.rc"));
    assert!(!compiled.units.iter().any(|unit| unit.id == "starship"));
    assert!(!compiled.service_files["env.seed"].contains("STARSHIP_CONFIG"));

    let mut daemon_off = fixture_evaluated("valid-starship-desktop.nix");
    daemon_off.spec.programs.starship.enable = false;
    let compiled = compile_units(1, &daemon_off).unwrap();
    assert!(!compiled.units.iter().any(|unit| unit.id == "starship"));
    assert!(!compiled.service_files.contains_key("starship.toml"));
    assert!(!compiled.service_files.contains_key("starship.rc"));
}

#[test]
fn env_seed_adds_colorterm_and_starship_config_deterministically() {
    let desktop = fixture_compiled("valid-starship-desktop.nix");
    assert_eq!(desktop.service_files["env.seed"], "COLORTERM=truecolor\n");
    assert!(!desktop.service_files["env.seed"].contains("/cfg/r9/current/svc/starship.toml"));

    let ttf = fixture_compiled("valid-desktop-ttf-font.nix");
    assert_eq!(ttf.service_files["env.seed"], "");
    assert!(!ttf.service_files["env.seed"].contains("COLORTERM"));

    let mut explicit_colorterm = fixture_evaluated("valid-starship-desktop.nix");
    explicit_colorterm
        .spec
        .environment
        .variables
        .insert("COLORTERM".to_owned(), "256".to_owned());
    let compiled = compile_units(1, &explicit_colorterm).unwrap();
    assert_eq!(compiled.service_files["env.seed"], "COLORTERM=256\n");

    let mut config_path_wins = fixture_evaluated("valid-programs-rc-starship.nix");
    config_path_wins
        .spec
        .environment
        .variables
        .insert("STARSHIP_CONFIG".to_owned(), "/usr/glenda/lib/user.toml".to_owned());
    config_path_wins
        .spec
        .environment
        .variables
        .insert("AAA".to_owned(), "1".to_owned());
    config_path_wins
        .spec
        .environment
        .variables
        .insert("ZZZ".to_owned(), "2".to_owned());
    let compiled = compile_units(1, &config_path_wins).unwrap();
    assert_eq!(
        compiled.service_files["env.seed"],
        "AAA=1\nSTARSHIP_CONFIG=/usr/glenda/lib/starship.toml\nZZZ=2\n"
    );

    let mut user_override = fixture_evaluated("valid-starship-desktop.nix");
    user_override
        .spec
        .environment
        .variables
        .insert("STARSHIP_CONFIG".to_owned(), "/usr/glenda/lib/starship.toml".to_owned());
    let compiled = compile_units(1, &user_override).unwrap();
    assert_eq!(
        compiled.service_files["env.seed"],
        "COLORTERM=truecolor\nSTARSHIP_CONFIG=/usr/glenda/lib/starship.toml\n"
    );
    assert!(!compiled.service_files["env.seed"].contains("/cfg/r9/current/svc/starship.toml"));
}

#[test]
fn rexec_unit_uses_trusted_listen1_only_when_enabled() {
    let enabled = fixture_compiled("valid-rexec.nix");
    let unit = service_unit(&enabled, "rexec");
    assert_eq!(unit.kind, UnitKind::Daemon);
    assert_eq!(unit.bin, "/bin/listen1");
    assert_eq!(
        &unit.args[..8],
        [
            "-t",
            "tcp!*!17009",
            "/bin/rexexec",
            "dom=acme.r9",
            "service=rexec",
            "user=rexecsvc",
            "uid=18446744073709551615",
            "profile=rexec",
        ]
    );
    assert!(unit.args.contains(&"node_digest=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned()));
    assert!(unit.args.contains(&"epoch_floor=7".to_owned()));
    for arg in &unit.args {
        for forbidden in ["crl=", "required_groups=", "factotum_rpc=", "secret=", "password=", "psk=", "!priv=", "!sign="] {
            assert!(!arg.contains(forbidden), "forbidden rexec unit arg {arg}");
        }
    }

    let disabled = fixture_compiled("valid-terminal-min.nix");
    assert!(!disabled.units.iter().any(|unit| unit.id == "rexec"));
}
