use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use inst::wizard::{GIB, HardwareInventory, ProbedDisk, TopologyChoice};
use inst::{InstOptions, parse_args, run_with};

fn inventory() -> HardwareInventory {
    HardwareInventory {
        arch: "x86_64".to_owned(),
        disks: vec![ProbedDisk {
            dev_dir: "/dev/nvme0n1".to_owned(),
            model: "Test NVMe".to_owned(),
            total_bytes: 32 * GIB,
            sector_size: 4096,
        }],
        ..HardwareInventory::default()
    }
}

fn temp_dir(label: &str) -> PathBuf {
    // The CLI enforces Plan 9's 96-byte exec argument cap, so the fixture's
    // paths must fit under it even when the host TMPDIR is long.
    let base = if cfg!(unix) && PathBuf::from("/tmp").is_dir() {
        PathBuf::from("/tmp")
    } else {
        std::env::temp_dir()
    };
    let path = base.join(format!(
        "r9i-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn dry_run_stages_valid_nix_and_never_invokes_rebuild() {
    let dir = temp_dir("dry");
    let stage = dir.join("stage");
    let options = parse_args(&[
        "--dry-run".to_owned(),
        "--stage-dir".to_owned(),
        stage.to_string_lossy().into_owned(),
        "--sysname".to_owned(),
        "desk".to_owned(),
        "--domain".to_owned(),
        "glenda.r9".to_owned(),
    ])
    .unwrap();
    let lines = run_with(&options, inventory()).unwrap();
    assert!(lines[0].starts_with("OK sysname=desk arch=x86_64 digest="));
    assert!(lines.iter().any(|line| line.starts_with("dry-run:")));
    assert!(stage.join("hardware.nix").is_file());
    assert!(stage.join("configuration.nix").is_file());
    let config = fs::read_to_string(stage.join("configuration.nix")).unwrap();
    assert!(config.contains("imports = [ ./hardware.nix ];"));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn install_invokes_r9_rebuild_with_the_staged_configuration() {
    let dir = temp_dir("invoke");
    let stage = dir.join("stage");
    let capture = dir.join("argv.txt");
    let script = dir.join("r9-rebuild-fake");
    fs::write(&script, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", capture.display()))
        .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let options = InstOptions {
        stage_dir: stage.to_string_lossy().into_owned(),
        rebuild_bin: script.to_string_lossy().into_owned(),
        yes: true,
        ..InstOptions::default()
    };
    let lines = run_with(&options, inventory()).unwrap();
    assert!(lines.iter().any(|line| line.contains("invoking")));
    assert!(lines.iter().any(|line| line.starts_with("installed generation")));

    let captured = fs::read_to_string(&capture).unwrap();
    let argv: Vec<&str> = captured.lines().collect();
    assert_eq!(argv[0], "install");
    assert_eq!(argv[1], "--config");
    assert_eq!(argv[2], stage.join("configuration.nix").to_string_lossy());
    assert_eq!(argv[3], "--yes");

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn install_without_yes_is_refused_before_spawning() {
    let dir = temp_dir("noyes");
    let script = dir.join("r9-rebuild-fake");
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let options = InstOptions {
        stage_dir: dir.join("stage").to_string_lossy().into_owned(),
        rebuild_bin: script.to_string_lossy().into_owned(),
        ..InstOptions::default()
    };
    let error = run_with(&options, inventory()).unwrap_err();
    assert!(error.contains("--yes"), "{error}");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cli_overrides_select_topology_identity_and_disk() {
    let dir = temp_dir("overrides");
    let options = parse_args(&args(&[
        "--dry-run",
        "--stage-dir",
        dir.join("stage").to_str().unwrap(),
        "--topology",
        "2",
        "--sysname",
        "gpu04",
        "--domain",
        "acme.r9",
        "--disk",
        "0",
        "--arch",
        "aarch64",
    ]))
    .unwrap();
    assert_eq!(options.topology, Some(TopologyChoice::JoinExistingDomain));
    let core = inst::build_core(&options, inventory()).unwrap();
    assert_eq!(core.sysname, "gpu04");
    assert_eq!(core.domain, "acme.r9");
    assert_eq!(core.hw.arch, "aarch64");
    assert_eq!(core.topology, TopologyChoice::JoinExistingDomain);
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn invalid_arguments_and_out_of_range_disks_are_reported() {
    assert!(parse_args(&args(&["--bogus"])).is_err());
    assert!(parse_args(&args(&["--stage-dir"])).is_err());
    assert!(parse_args(&args(&["--arch", "mips"])).is_err());
    assert!(parse_args(&args(&["--topology", "9"])).is_err());
    assert!(parse_args(&args(&["--disk", "many"])).is_err());

    let options = InstOptions { disk: Some(7), ..InstOptions::default() };
    let error = inst::build_core(&options, inventory()).unwrap_err();
    assert!(error.contains("out of range"), "{error}");
}

#[test]
fn overlong_stage_paths_fail_the_argv_ceiling() {
    let dir = temp_dir("long");
    let stage = dir.join("s".repeat(120));
    let options = InstOptions {
        stage_dir: stage.to_string_lossy().into_owned(),
        yes: true,
        ..InstOptions::default()
    };
    let error = run_with(&options, inventory()).unwrap_err();
    assert!(error.contains("safe cap"), "{error}");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn gui_view_renders_steps_topology_sas_and_nix_preview() {
    let mut core = inst::build_core(&InstOptions::default(), inventory()).unwrap();
    let mut view = inst::gui::InstGui::new(&mut core, 1180, 760);
    assert_eq!(view.sas_badge_text().len(), 9);
    assert!(view.sas_badge_text().contains('-'));
    assert_eq_four_words(view.sas_word_text());
    assert!(!view.nix_preview().is_empty());
    assert_eq!(view.page(), inst::widget::flow::Page::Welcome);
    let scene = view.build_scene();
    assert!(scene.len() > 20);
    let sprites = scene
        .primitives()
        .iter()
        .filter(|primitive| {
            matches!(primitive, r9_gpui::scene::ScenePrimitive::MonochromeSprite(_))
        })
        .count();
    assert!(sprites > 20, "GUI must paint real text sprites, got {sprites}");
    assert!(view.painted_text().contains("Welcome"));
    assert!(view.painted_text().contains("No mutation"));

    let key = |name: &str| r9_gpui::KeyDownEvent {
        keystroke: r9_gpui::Keystroke::new(name),
        text: None,
        is_held: false,
    };
    assert_eq!(view.handle_key(&key("space")), inst::gui::GuiAction::Changed);
    assert_eq!(view.handle_key(&key("tab")), inst::gui::GuiAction::Changed);
    assert_eq!(view.handle_key(&key("tab")), inst::gui::GuiAction::Changed);
}

fn assert_eq_four_words(words: &str) {
    assert_eq!(words.split('-').count(), 4, "{words}");
}

#[test]
fn graphical_frontend_falls_back_when_the_display_is_absent() {
    let mut core = inst::build_core(&InstOptions::default(), inventory()).unwrap();
    if !inst::gui::display_available() {
        let error = inst::gui::run_gui(&mut core).unwrap_err();
        assert!(error.contains("falling back"), "{error}");
    }
}

#[test]
fn root_flag_is_forwarded_to_r9_rebuild_install() {
    let dir = temp_dir("target-root");
    let stage = dir.join("cfg");
    let target = dir.join("mnt");
    let capture = dir.join("argv.txt");
    let script = dir.join("r9-rebuild-fake");
    fs::write(&script, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", capture.display()))
        .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let options = parse_args(&args(&[
        "--non-interactive",
        "--stage-dir",
        stage.to_str().unwrap(),
        "--root",
        target.to_str().unwrap(),
        "--fossil-root",
        "#S/sdF0/data",
        "--topology",
        "2",
        "--sysname",
        "inst01",
        "--domain",
        "glenda.r9",
        "--arch",
        "aarch64",
        "--r9-rebuild",
        script.to_str().unwrap(),
        "--yes",
    ]))
    .unwrap();
    assert!(options.non_interactive);
    assert_eq!(options.root, target.to_string_lossy());
    assert_eq!(options.fossil_root.as_deref(), Some("#S/sdF0/data"));

    let lines = run_with(&options, inventory()).unwrap();
    assert!(lines[0].starts_with("OK sysname=inst01 arch=aarch64 digest="));
    assert!(lines.iter().any(|line| line.starts_with("installed generation")));

    let config = fs::read_to_string(stage.join("configuration.nix")).unwrap();
    assert!(config.contains("boot.root.method = \"fossil\";"), "{config}");
    assert!(config.contains("boot.root.device = \"#S/sdF0/data\";"), "{config}");
    assert!(config.contains("boot.nvram.partition = \"ram-ephemeral\";"), "{config}");
    assert!(config.contains("enable = false;"), "{config}");
    assert!(!config.contains("system.autoUpgrade.enable = true"), "{config}");

    let captured = fs::read_to_string(&capture).unwrap();
    let argv: Vec<&str> = captured.lines().collect();
    assert_eq!(
        argv,
        vec![
            "install",
            "--config",
            stage.join("configuration.nix").to_str().unwrap(),
            "--root",
            target.to_str().unwrap(),
            "--yes",
        ]
    );

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn gui_quit_before_apply_preserves_core_and_does_not_stage_files() {
    let mut core = inst::build_core(&InstOptions::default(), inventory()).unwrap();
    let before_config = core.config_nix_buf.clone();
    let before_hardware = core.hardware_nix_buf.clone();
    let before_sysname = core.sysname.clone();
    let before_domain = core.domain.clone();
    let stage = core.stage_dir.clone();
    let mut view = inst::gui::InstGui::new(&mut core, 1180, 760);
    let _ = view.build_scene();
    let key = r9_gpui::KeyDownEvent {
        keystroke: r9_gpui::Keystroke::new("escape"),
        text: None,
        is_held: false,
    };
    assert_eq!(view.handle_key(&key), inst::gui::GuiAction::Quit);
    assert_eq!(view.core().config_nix_buf, before_config);
    assert_eq!(view.core().hardware_nix_buf, before_hardware);
    assert_eq!(view.core().sysname, before_sysname);
    assert_eq!(view.core().domain, before_domain);
    drop(view);
    assert_eq!(core.config_nix_buf, before_config);
    assert_eq!(core.hardware_nix_buf, before_hardware);
    assert!(!stage.exists(), "quit before apply must not write stage files");
}
