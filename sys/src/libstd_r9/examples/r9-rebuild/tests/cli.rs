use std::fs;
use std::path::PathBuf;

use r9_rebuild::supervisor::SupervisorLink;
use r9_rebuild::{
    CliCommand, DEFAULT_CONFIG, activation_generation, parse_cli, run_cli, run_cli_with,
};

const ROOT_CA: &str = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a4b6c8d0e1f2a3b4c5d6e7f8091";

fn config(gpu: bool) -> String {
    format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "gpu04"; domain = "acme.r9"; }};
          mesh.join = {{
            enable = true;
            authorityEndpoints = [ "10.20.0.2:564" ];
            rootCaPub = "{ROOT_CA}";
            enrollmentMethod = "interactive-sas";
          }};
          boot.nvram.unlockPolicy = "platform-seed";
          services.venti = {{
            enable = true;
            arenas = [ "/dev/nvme0n1/arenas0" ];
            index  = [ "/dev/nvme0n1/isect0" ];
          }};
          services.cpu.enable = true;
          services.gpu.enable = {gpu};
          system.stateVersion = "2026.12";
        }}
        "#
    )
}

fn temp_dir(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "r9-rebuild-cli-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn check_reports_the_digest_and_enforces_the_argv_bound() {
    let dir = temp_dir("check");
    let config_path = dir.join("configuration.nix");
    fs::write(&config_path, config(false)).unwrap();

    let output = run_cli(&args(&[
        "check",
        "--config",
        config_path.to_str().unwrap(),
        "--arch",
        "x86_64",
    ]))
    .unwrap();
    assert_eq!(output.len(), 1);
    assert!(output[0].starts_with("OK sysname=gpu04 domain=acme.r9 arch=x86_64 digest="));
    assert!(output[0].contains("units="));

    let too_long = config(false).replacen(
        "system.stateVersion",
        &format!("boot.kernelParams = [ \"{}\" ];\n          system.stateVersion", "x".repeat(97)),
        1,
    );
    fs::write(&config_path, too_long).unwrap();
    let error = run_cli(&args(&[
        "check",
        "--config",
        config_path.to_str().unwrap(),
        "--arch",
        "x86_64",
    ]))
    .unwrap_err();
    assert!(error.contains("E_ARGV_LIMIT_128B") || error.contains("96"), "{error}");

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn build_install_switch_rollback_form_one_end_to_end_story() {
    let dir = temp_dir("lifecycle");
    let root = dir.join("root");
    fs::create_dir_all(root.join("n/9fat")).unwrap();
    let config_path = dir.join("configuration.nix");
    fs::write(&config_path, config(false)).unwrap();
    let root_flag = root.to_str().unwrap().to_owned();
    let config_flag = config_path.to_str().unwrap().to_owned();

    let built = run_cli(&args(&[
        "build",
        "--config",
        &config_flag,
        "--root",
        &root_flag,
        "--generations",
        "3",
    ]))
    .unwrap();
    assert!(built[0].starts_with("Staged gen-0001 digest="));

    let listed = run_cli(&args(&["generations", "--root", &root_flag])).unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].starts_with("  gen-0001"));

    let no_yes = run_cli(&args(&["install", "--config", &config_flag, "--root", &root_flag]))
        .unwrap_err();
    assert!(no_yes.contains("--yes"));

    fs::write(&config_path, config(true)).unwrap();
    let switched = run_cli(&args(&[
        "switch",
        "--config",
        &config_flag,
        "--root",
        &root_flag,
    ]))
    .unwrap();
    assert!(switched[0].starts_with("OK gen=gen-0002"));
    assert!(switched[0].contains("started="));
    assert_eq!(
        fs::read_to_string(root.join("cfg/r9/current")).unwrap().trim(),
        "gen-0002"
    );

    let rolled = run_cli(&args(&["rollback", "--root", &root_flag])).unwrap();
    assert!(rolled[0].starts_with("Rolled back to gen-0001"));
    assert_eq!(
        fs::read_to_string(root.join("cfg/r9/current")).unwrap().trim(),
        "gen-0001"
    );

    let listed = run_cli(&args(&["generations", "--root", &root_flag])).unwrap();
    assert!(listed.iter().any(|line| line.starts_with("* gen-0001")));
    assert!(listed.iter().any(|line| line.starts_with("  gen-0002")));

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn nvram_seal_and_verify_never_print_the_payload() {
    let dir = temp_dir("nvram");
    let device = dir.join("r9nvram");
    fs::write(&device, []).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&device).unwrap();
    file.set_len(4 * 1024 * 1024).unwrap();
    drop(file);

    let secret = dir.join("secret");
    fs::write(&secret, b"correct-horse-glenda-staple").unwrap();
    let payload = dir.join("factotum.ctl");
    fs::write(
        &payload,
        "key proto=mesh_ca dom=acme.r9 kid=1 pub=8f1c\n\
         key proto=beacon_sig dom=acme.r9 !signpriv=aa11\n",
    )
    .unwrap();

    let sealed = run_cli(&args(&[
        "nvram-seal",
        "--device",
        device.to_str().unwrap(),
        "--secret-file",
        secret.to_str().unwrap(),
        "--payload",
        payload.to_str().unwrap(),
        "--policy",
        "platform-seed",
    ]))
    .unwrap();
    assert!(sealed[0].starts_with("Sealed primary vault tx_seq=1 bytes="));

    let verified = run_cli(&args(&[
        "nvram-verify",
        "--device",
        device.to_str().unwrap(),
        "--secret-file",
        secret.to_str().unwrap(),
    ]))
    .unwrap();
    assert!(verified[0].starts_with("OK tx_seq=1 bytes="));
    assert!(verified[0].ends_with("lines=2"));
    assert!(!verified[0].contains("8f1c"));
    assert!(!verified[0].contains("aa11"));

    fs::write(&secret, b"wrong-secret").unwrap();
    let error = run_cli(&args(&[
        "nvram-verify",
        "--device",
        device.to_str().unwrap(),
        "--secret-file",
        secret.to_str().unwrap(),
    ]))
    .unwrap_err();
    assert!(error.contains("MAC"), "{error}");

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cli_rejects_unknown_commands_flags_and_missing_values() {
    assert!(parse_cli(&args(&["frobnicate"])).is_err());
    assert!(parse_cli(&args(&["check", "--config"])).is_err());
    assert!(parse_cli(&args(&["build", "--config", "x", "--arch", "mips"])).is_err());
    assert!(parse_cli(&args(&["check", "--config", "x", "--bogus"])).is_err());
    assert!(parse_cli(&args(&["nvram-verify", "--device", "x"])).is_err());
    assert!(matches!(parse_cli(&args(&["help"])).unwrap(), CliCommand::Help));
}

#[test]
fn cli_parses_every_documented_flag() {
    let parsed = parse_cli(&args(&[
        "switch",
        "--config",
        "/cfg/r9/configuration.nix",
        "--root",
        "/tmp/root",
        "--generations",
        "4",
        "--arch",
        "aarch64",
        "--apply",
    ]))
    .unwrap();
    assert_eq!(
        parsed,
        CliCommand::Switch {
            config: "/cfg/r9/configuration.nix".to_owned(),
            root: "/tmp/root".to_owned(),
            generations: 4,
            apply: true,
            arch: "aarch64".to_owned(),
            stub_blobs: false,
        }
    );
}
#[test]
fn install_with_yes_stages_and_promotes_the_first_generation() {
    let dir = temp_dir("install");
    let root = dir.join("root");
    let config_path = dir.join("configuration.nix");
    fs::write(&config_path, config(false)).unwrap();

    let output = run_cli(&args(&[
        "install",
        "--config",
        config_path.to_str().unwrap(),
        "--root",
        root.to_str().unwrap(),
        "--yes",
    ]))
    .unwrap();
    assert!(output[0].starts_with("Installed gen-0001"));
    assert_eq!(
        fs::read_to_string(root.join("cfg/r9/current")).unwrap().trim(),
        "gen-0001"
    );
    assert!(root.join("cfg/r9/generations/gen-0001/service.manifest").is_file());

    fs::remove_dir_all(&dir).unwrap();
}

fn desktop_config(desktop: Option<(u32, &str)>) -> String {
    // Desktop companion daemons stay off here so the session-toggle test only
    // observes the session-owned rio unit (no host spawns).
    let block = match desktop {
        Some((workspaces, launch)) => format!(
            "services.desktop = {{ enable = true; vdbar.localWorkspaces = {workspaces}; \
             autoLaunch = [ {launch} ]; }};\n\
             services.desktop.plumber.enable = false; \
             services.webfs.enable = false; \
             services.audio.mux.enable = false;"
        ),
        None => String::new(),
    };
    config(false).replacen(
        "services.cpu.enable = true;",
        "services.cpu.enable = false;",
        1,
    ).replacen(
        "system.stateVersion",
        &format!("{block}\n          system.stateVersion"),
        1,
    )
}

struct Tree {
    dir: PathBuf,
    root: String,
    config: PathBuf,
}

impl Tree {
    fn new(label: &str) -> Self {
        let dir = temp_dir(label);
        let root = dir.join("root");
        fs::create_dir_all(&root).unwrap();
        let config = dir.join("configuration.nix");
        Self { root: root.to_str().unwrap().to_owned(), dir, config }
    }

    fn run(&self, command: &str, desktop: Option<(u32, &str)>, extra: &[&str]) -> Vec<String> {
        fs::write(&self.config, desktop_config(desktop)).unwrap();
        let mut argv =
            args(&[command, "--config", self.config.to_str().unwrap(), "--root", &self.root]);
        argv.extend(args(extra));
        run_cli(&argv).unwrap()
    }

    fn current(&self) -> String {
        fs::read_to_string(PathBuf::from(&self.root).join("cfg/r9/current"))
            .unwrap()
            .trim()
            .to_owned()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn has(lines: &[String], needle: &str) -> bool {
    lines.iter().any(|line| line.contains(needle))
}

#[test]
fn apply_with_only_a_desktop_payload_change_spawns_nothing_and_reports_pending() {
    let tree = Tree::new("desktop-payload");
    tree.run("switch", Some((4, "\"acme\"")), &[]);
    // A host spawn of any changed or "fresh" unit would fail, so success proves no process action.
    let out = tree.run("switch", Some((6, "\"acme\"")), &["--apply"]);
    assert!(has(&out, "desktop: session reload pending (gen-0002)"), "{out:?}");
    assert!(!has(&out, "next login"), "{out:?}");
    assert!(has(&out, "APPLIED kept="), "{out:?}");
    assert!(has(&out, "stopped=0 reloaded=0 started=0 session_pending=1"), "{out:?}");
    assert!(has(&out, "desired=gen-0002"), "{out:?}");
    assert!(has(&out, "session=pending(gen-0002)"), "{out:?}");
    assert_eq!(tree.current(), "gen-0002");
}

#[test]
fn enabling_or_disabling_the_desktop_defers_to_next_login_without_spawning_rio() {
    let tree = Tree::new("desktop-toggle");
    tree.run("switch", None, &[]);
    let enabled = tree.run("switch", Some((4, "\"acme\"")), &["--apply"]);
    assert!(has(&enabled, "desktop: enable takes effect at next login (gen-0002)"), "{enabled:?}");
    assert!(has(&enabled, "started=0"), "{enabled:?}");

    let disabled = tree.run("switch", None, &["--apply"]);
    assert!(has(&disabled, "desktop: session reload pending (gen-0003)"), "{disabled:?}");
    assert!(has(&disabled, "desktop: disable takes effect at next login (gen-0003)"));
    assert!(has(&disabled, "stopped=0"), "{disabled:?}");
}

#[test]
fn launch_list_changes_are_reported_for_next_login() {
    let tree = Tree::new("desktop-launch");
    tree.run("switch", Some((4, "\"acme\"")), &[]);
    let out = tree.run("switch", Some((4, "\"acme\" \"stats\"")), &[]);
    assert!(has(&out, "desktop: session reload pending (gen-0002)"), "{out:?}");
    assert!(has(&out, "desktop: launch-list change takes effect at next login (gen-0002)"));
}

#[test]
fn rollback_restores_current_and_reports_a_pending_session_reload() {
    let tree = Tree::new("desktop-rollback");
    tree.run("switch", Some((4, "\"acme\"")), &[]);
    tree.run("switch", Some((6, "\"acme\"")), &[]);
    let rolled = run_cli(&args(&["rollback", "--root", &tree.root])).unwrap();
    assert!(rolled[0].starts_with("Rolled back to gen-0001"), "{rolled:?}");
    assert!(has(&rolled, "desktop: session reload pending (gen-0001)"), "{rolled:?}");
    assert_eq!(tree.current(), "gen-0001");
}

#[test]
fn build_never_moves_current() {
    let tree = Tree::new("desktop-build");
    tree.run("switch", Some((4, "\"acme\"")), &[]);
    let built = tree.run("build", Some((6, "\"acme\"")), &[]);
    assert!(built[0].starts_with("Staged gen-0002"), "{built:?}");
    assert!(!has(&built, "desktop:"), "{built:?}");
    assert_eq!(tree.current(), "gen-0001");
}

#[test]
fn help_lists_every_command() {
    let output = run_cli(&args(&["help"])).unwrap();
    let text = output.join("\n");
    for command in [
        "check",
        "build",
        "switch",
        "install",
        "rollback",
        "generations",
        "test",
        "confirm",
        "status",
        "boot-activate",
        "nvram-seal",
        "nvram-verify",
    ] {
        assert!(text.contains(command), "missing {command}");
    }
}

// ---- the activation's commands: through the resident when one is posted ----

/// A resident that answers in order, or refuses, and remembers what it was asked.
struct FakeResident {
    posted: bool,
    answers: std::cell::RefCell<std::collections::VecDeque<Result<String, String>>>,
    asked: std::cell::RefCell<Vec<String>>,
}

impl FakeResident {
    fn new(posted: bool, answers: &[Result<&str, &str>]) -> Self {
        Self {
            posted,
            answers: std::cell::RefCell::new(
                answers
                    .iter()
                    .map(|answer| match answer {
                        Ok(ok) => Ok((*ok).to_owned()),
                        Err(error) => Err((*error).to_owned()),
                    })
                    .collect(),
            ),
            asked: std::cell::RefCell::new(Vec::new()),
        }
    }

    fn asked(&self) -> Vec<String> {
        self.asked.borrow().clone()
    }
}

impl SupervisorLink for FakeResident {
    fn posted(&self) -> bool {
        self.posted
    }

    fn rpc(&self, command: &str) -> Result<String, String> {
        self.asked.borrow_mut().push(command.to_owned());
        self.answers
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| Err(format!("not asked: {command}")))
    }
}

const SWITCHED: &str = "gen=gen-0002 kept=2 stopped=0 reloaded=0 started=0 session_pending=0";
const STATUS: &str = "gen=gen-0002 desired=gen-0002 previous=gen-0001 state=stable session=synced units=crlsync,discover";

#[test]
fn boot_activate_takes_its_generation_from_the_flag_then_the_pointer() {
    let tree = Tree::new("boot-activate");
    let root = r9_rebuild::generation::GenerationRoot::new(&tree.root);
    // A root with no generation, and no flag: the named error.
    assert_eq!(
        activation_generation(&root, None).unwrap_err(),
        "no active generation found in /cfg/r9/current"
    );
    assert_eq!(
        activation_generation(&root, Some("current")).unwrap_err(),
        "--gen 'current' is not a generation (gen-NNNN)"
    );
    tree.run("switch", None, &[]);
    assert_eq!(activation_generation(&root, None).unwrap(), (1, "gen-0001".to_owned()));
    assert_eq!(activation_generation(&root, Some("gen-0007")).unwrap(), (7, "gen-0007".to_owned()));
}

#[test]
fn switch_and_rollback_go_through_a_posted_supervisor() {
    let tree = Tree::new("via-resident");
    tree.run("switch", None, &[]);
    let config = tree.config.to_str().unwrap();
    let resident = FakeResident::new(true, &[Ok(SWITCHED), Ok(STATUS)]);
    let switched =
        run_cli_with(&args(&["switch", "--config", config, "--root", &tree.root]), &resident)
            .unwrap();
    assert_eq!(switched[0], "OK gen=gen-0002 kept=2 stopped=0 reloaded=0 started=0");
    assert_eq!(
        &switched[1..],
        [
            "APPLIED kept=2 stopped=0 reloaded=0 started=0 session_pending=0",
            &format!("STATUS {STATUS}"),
        ]
    );
    assert_eq!(resident.asked(), ["SWITCH gen-0002", "STATUS"]);
    // The pointer is the resident's to move; this process left it.
    assert_eq!(tree.current(), "gen-0001");
    // As the resident leaves it after the switch above.
    let root = r9_rebuild::generation::GenerationRoot::new(&tree.root);
    root.write_current(2).unwrap();

    let resident = FakeResident::new(
        true,
        &[
            Ok("gen=gen-0001 kept=2 stopped=0 reloaded=0 started=0 session_pending=1"),
            Ok(
                "gen=gen-0001 desired=gen-0001 previous=- state=stable session=pending(gen-0001) units=crlsync,discover",
            ),
        ],
    );
    let rolled =
        run_cli_with(&args(&["rollback", "--root", &tree.root, "--to", "gen-0001"]), &resident)
            .unwrap();
    assert_eq!(rolled[0], "Rolled back to gen-0001 kept=2 stopped=0 reloaded=0 started=0");
    assert_eq!(
        &rolled[1..],
        [
            "desktop: session reload pending (gen-0001)",
            "APPLIED kept=2 stopped=0 reloaded=0 started=0 session_pending=1",
            "STATUS gen=gen-0001 desired=gen-0001 previous=- state=stable session=pending(gen-0001) units=crlsync,discover",
        ]
    );
    assert_eq!(resident.asked(), ["SWITCH gen-0001", "STATUS"]);
    assert_eq!(tree.current(), "gen-0002", "and this process left it there too");
}

#[test]
fn a_refused_switch_says_why_and_leaves_the_pointer() {
    let tree = Tree::new("refused");
    tree.run("switch", None, &[]);
    let config = tree.config.to_str().unwrap();
    let resident = FakeResident::new(
        true,
        &[Err("reconciliation failed: failed to start unit 'venti': spawn /bin/ventisrv")],
    );
    let error =
        run_cli_with(&args(&["switch", "--config", config, "--root", &tree.root]), &resident)
            .unwrap_err();
    assert!(error.contains("reconciliation failed: failed to start unit 'venti'"), "{error}");
    assert_eq!(tree.current(), "gen-0001");
    assert_eq!(resident.asked(), ["SWITCH gen-0002"]);

    // An answer that is not a switch's is not passed off as one.
    let resident = FakeResident::new(true, &[Ok("bye gen=0001")]);
    let error =
        run_cli_with(&args(&["switch", "--config", config, "--root", &tree.root]), &resident)
            .unwrap_err();
    assert!(error.contains("has no 'kept'"), "{error}");
}

#[test]
fn test_confirm_and_status_are_the_resident_s() {
    let tree = Tree::new("resident");
    tree.run("switch", None, &[]);
    let config = tree.config.to_str().unwrap();
    // Not posted: refused before anything is staged.
    for command in [
        vec!["test", "--config", config, "--root", tree.root.as_str()],
        vec!["confirm"],
        vec!["status"],
    ] {
        let error = run_cli_with(&args(&command), &FakeResident::new(false, &[])).unwrap_err();
        assert!(error.contains("resident supervisor is not posted"), "{command:?}: {error}");
    }
    let listed = run_cli(&args(&["generations", "--root", &tree.root])).unwrap();
    assert_eq!(listed.len(), 1);

    let tested = "gen=gen-0002 kept=2 stopped=0 reloaded=0 started=0 session_pending=0 watchdog=15s revert_to=gen-0001";
    let resident = FakeResident::new(true, &[Ok(tested)]);
    let out = run_cli_with(
        &args(&["test", "--config", config, "--root", &tree.root, "--revert-after", "15"]),
        &resident,
    )
    .unwrap();
    assert_eq!(out, [tested]);
    assert_eq!(resident.asked(), ["TEST gen-0002 15"]);
    // Staged, and not promoted.
    assert_eq!(tree.current(), "gen-0001");
    let listed = run_cli(&args(&["generations", "--root", &tree.root])).unwrap();
    assert!(listed.iter().any(|line| line.starts_with("  gen-0002")), "{listed:?}");

    // The watchdog is clamped, and 120 seconds unless given.
    for (number, given, asked) in [(3, "1", "5"), (4, "99999", "3600"), (5, "", "120")] {
        let mut command = vec!["test", "--config", config, "--root", tree.root.as_str()];
        if !given.is_empty() {
            command.extend(["--revert-after", given]);
        }
        let resident = FakeResident::new(true, &[Ok(tested)]);
        run_cli_with(&args(&command), &resident).unwrap();
        assert_eq!(resident.asked(), [format!("TEST gen-{number:04} {asked}")]);
    }

    let resident = FakeResident::new(true, &[Ok("confirmed gen=gen-0002")]);
    assert_eq!(run_cli_with(&args(&["confirm"]), &resident).unwrap(), ["confirmed gen=gen-0002"]);
    assert_eq!(resident.asked(), ["CONFIRM"]);
    let resident = FakeResident::new(true, &[Ok(STATUS)]);
    assert_eq!(run_cli_with(&args(&["status"]), &resident).unwrap(), [format!("STATUS {STATUS}")]);
    assert_eq!(resident.asked(), ["STATUS"]);
    let resident = FakeResident::new(true, &[Err("a test watchdog is already pending")]);
    assert_eq!(
        run_cli_with(&args(&["confirm"]), &resident).unwrap_err(),
        "a test watchdog is already pending"
    );
}

#[test]
fn cli_parses_the_activation_commands() {
    let arch = r9_rebuild::default_arch().to_owned();
    assert_eq!(
        parse_cli(&args(&["boot-activate"])).unwrap(),
        CliCommand::BootActivate { generation: None, root: "/".to_owned(), nvram: None }
    );
    assert_eq!(
        parse_cli(&args(&["boot-activate", "--gen", "gen-0002", "--root", "/tmp/root"])).unwrap(),
        CliCommand::BootActivate {
            generation: Some("gen-0002".to_owned()),
            root: "/tmp/root".to_owned(),
            nvram: None,
        }
    );
    assert_eq!(parse_cli(&args(&["confirm"])).unwrap(), CliCommand::Confirm);
    assert_eq!(parse_cli(&args(&["status"])).unwrap(), CliCommand::Status);
    assert_eq!(
        parse_cli(&args(&["test"])).unwrap(),
        CliCommand::Test {
            config: DEFAULT_CONFIG.to_owned(),
            root: "/".to_owned(),
            generations: 10,
            revert_after: None,
            arch: arch.clone(),
            stub_blobs: false,
        }
    );
    assert_eq!(
        parse_cli(&args(&[
            "test",
            "--config",
            "/c.nix",
            "--revert-after",
            "30",
            "--generations",
            "3",
            "--arch",
            "aarch64",
            "--allow-stub-blobs",
        ]))
        .unwrap(),
        CliCommand::Test {
            config: "/c.nix".to_owned(),
            root: "/".to_owned(),
            generations: 3,
            revert_after: Some(30),
            arch: "aarch64".to_owned(),
            stub_blobs: true,
        }
    );
    for bad in [
        vec!["test", "--revert-after", "soon"],
        vec!["boot-activate", "--gen"],
        vec!["confirm", "extra"],
        vec!["status", "--bogus"],
    ] {
        assert!(parse_cli(&args(&bad)).is_err(), "{bad:?}");
    }
    // Off r9 the resident's own start is refused by the command runner.
    let error = run_cli(&args(&["boot-activate", "--root", "/nowhere"])).unwrap_err();
    assert!(error.starts_with("boot-activate is the resident supervisor itself"), "{error}");
}
