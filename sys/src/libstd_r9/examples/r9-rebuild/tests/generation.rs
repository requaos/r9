use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use r9_desktop_config::{
    CodecError, ColorRole, DesktopFile, LaunchMeta, RawDesktopSettings, decode, encode, validate,
};
use r9_nixcfg::schema::Arch;
use r9_nixcfg::{MemoryLoader, StdFsLoader, evaluate_node_config};
use r9_rebuild::generation::{
    BootEntry, GenerationError, GenerationRoot, MAX_SAFE_ARGV_LEN, compile_units,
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

fn fixture_compiled(name: &str) -> r9_rebuild::generation::CompiledGeneration {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(5)
        .expect("repo root")
        .to_path_buf();
    let path = root.join("gates/nixcfg/fixtures").join(name);
    let evaluated = evaluate_node_config(&StdFsLoader, path.to_str().unwrap(), "x86_64")
        .unwrap_or_else(|error| panic!("{name}: {error}"));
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
    assert_eq!(service_unit(&security, "crlsync").bin, "/bin/crlsync");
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
