use std::fs;
use std::path::PathBuf;

use r9_rebuild::{CliCommand, parse_cli, run_cli};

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
    assert!(parse_cli(&args(&["check"])).is_err());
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

#[test]
fn help_lists_every_command() {
    let output = run_cli(&args(&["help"])).unwrap();
    let text = output.join("\n");
    for command in [
        "check", "build", "switch", "install", "rollback", "generations", "nvram-seal",
        "nvram-verify",
    ] {
        assert!(text.contains(command), "missing {command}");
    }
}
