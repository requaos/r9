mod common;

use std::fs;
use std::process::{Command, Stdio};

use common::{TempRoot, hex, parse_hex32_file};
use r9term_proto::enrollment::{EnrollmentQr, QrKind};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_meshsetup")
}

fn run(args: &[&str], stdin: Option<&str>) -> std::process::Output {
    let mut command = Command::new(bin());
    command.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin.is_some() {
        command.stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }
    let mut child = command.spawn().expect("spawn meshsetup");
    if let Some(text) = stdin {
        use std::io::Write;
        child.stdin.as_mut().unwrap().write_all(text.as_bytes()).unwrap();
    }
    child.wait_with_output().expect("wait meshsetup")
}

#[test]
fn cli_create_show_invite_and_verify_paths_do_not_echo_secrets() {
    let tmp = TempRoot::new("cli");
    let root = tmp.path().to_string_lossy().into_owned();
    let password_path = tmp.path().join("password");
    fs::write(&password_path, b"cli secret password\n").unwrap();
    let password_arg = password_path.to_string_lossy().into_owned();

    let create = run(
        &[
            "create",
            "--root",
            &root,
            "--address",
            "10.0.0.24",
            "--port",
            "17010",
            "--password-file",
            &password_arg,
            "--stage-only",
        ],
        None,
    );
    assert!(create.status.success(), "{}", String::from_utf8_lossy(&create.stderr));
    let stdout = String::from_utf8_lossy(&create.stdout).into_owned();
    assert!(stdout.contains("domain=glenda.r9"), "{stdout}");
    assert!(stdout.contains("endpoint=10.0.0.24"), "{stdout}");
    assert!(stdout.contains("groups=0,1"), "{stdout}");
    assert!(stdout.contains("ca-issuer="), "{stdout}");
    assert!(stdout.contains("created=true"), "{stdout}");
    let dir = tmp.path().join("adm/mesh/glenda.r9");
    let ca_seed = parse_hex32_file(&dir.join("ca.key"));
    let psk = parse_hex32_file(&dir.join("dom.psk"));
    let server_key = parse_hex32_file(&dir.join("server.x25519"));
    let secrets = [hex(&ca_seed), hex(&psk), hex(&server_key), "cli secret password".to_string()];
    for secret in &secrets {
        assert!(!stdout.contains(secret), "create stdout leaked secret");
        assert!(!String::from_utf8_lossy(&create.stderr).contains(secret));
    }

    let show = run(&["show", "--root", &root], None);
    assert!(show.status.success());
    let show_out = String::from_utf8_lossy(&show.stdout).into_owned();
    assert!(show_out.contains("domain=glenda.r9"));
    assert!(show_out.contains("groups=0,1"), "{show_out}");
    assert!(show_out.contains("next-step="));
    for secret in &secrets {
        assert!(!show_out.contains(secret), "show leaked secret");
    }

    let client_pub = {
        use crypto::key::{Dh25519, X25519};
        hex(&X25519.pubkey_from_secret(&[0x42u8; 32]))
    };
    let bundle_path = tmp.path().join("approved.r9enrol");
    let bundle_arg = bundle_path.to_string_lossy().into_owned();
    let invite = run(
        &[
            "invite",
            "--root",
            &root,
            "--name",
            "cli-client",
            "--pubkey",
            &client_pub,
            "--uri",
            "--dark-bg",
            "--bundle-out",
            &bundle_arg,
        ],
        None,
    );
    assert!(invite.status.success(), "{}", String::from_utf8_lossy(&invite.stderr));
    let stdout = String::from_utf8_lossy(&invite.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&invite.stderr).into_owned();
    assert!(stdout.contains("r9enroll://"), "{stdout}");
    assert!(!stdout.contains("r9enroll://v1/"), "{stdout}");
    assert!(!stdout.contains("r9enroll://v2/"), "{stdout}");
    assert!(stdout.contains("SAS: "), "{stdout}");
    assert!(stderr.contains("WARNING"), "{stderr}");
    for secret in &secrets {
        assert!(!stdout.contains(secret), "invite leaked secret");
        assert!(!stderr.contains(secret), "invite warning leaked secret");
    }
    let uri = stdout.lines().find(|line| line.starts_with("r9enroll://")).expect("URI line");
    let parsed = EnrollmentQr::from_uri(uri).expect("canonical enrollment QR parses CLI URI");
    assert_eq!(parsed.domain(), "glenda.r9");
    assert_eq!(parsed.gateway(), "tcp!10.0.0.24!17010");
    let QrKind::OfflineFile { .. } = parsed.kind() else { panic!("expected offline QR") };
    let bundle = fs::read(&bundle_path).unwrap();
    assert!(bundle.starts_with(b"R9ENROL\0"));
    parsed.check_file_commitment(&bundle).expect("bundle matches QR");
    assert!(!stdout.contains("r9enroll://v1/"));
    // Legacy invitation-file flag is rejected.
    let legacy = run(
        &["join", "--root", &root, "--invite-file", &bundle_arg],
        None,
    );
    assert!(!legacy.status.success());
    assert!(String::from_utf8_lossy(&legacy.stderr).contains("legacy"));

    // With no factotum ctl and no listener, verify exits non-zero with explicit failures.
    let verify = run(&["verify", "--root", &root], None);
    assert!(!verify.status.success());
    let out = String::from_utf8_lossy(&verify.stdout).into_owned();
    assert!(out.contains("FAIL "), "{out}");
    assert!(out.contains("factotum ctl"), "{out}");
    assert!(out.contains("cpusrv"), "{out}");

    // Missing state fails verify with a clear message.
    let missing = TempRoot::new("cli-missing");
    let missing_root = missing.path().to_string_lossy().into_owned();
    let verify = run(&["verify", "--root", &missing_root], None);
    assert!(!verify.status.success());
    assert!(String::from_utf8_lossy(&verify.stderr).contains("meshsetup:"));
}
