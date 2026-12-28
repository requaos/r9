//! Canonical `domctl` CLI rejects retired selectors, legacy invitation flags,
//! and removed legacy authority commands.

use std::process::Command;

fn domctl(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_domctl")).args(args).output().unwrap()
}

#[test]
fn rejects_invite_v2_and_legacy_formats() {
    for verb in ["invite-v2", "issue-v2"] {
        let out = domctl(&[verb]);
        assert!(!out.status.success(), "{verb} must be rejected");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("unknown subcommand"),
            "{verb}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    for verb in ["init-ca", "gen-node", "sign-pub", "issue-cert", "pack-crl", "inspect", "users"] {
        let out = domctl(&[verb]);
        assert!(!out.status.success(), "{verb} must be rejected");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("unknown subcommand"), "{verb}: {err}");
    }

    // Legacy flag-driven invitation generation is gone; canonical invite uses positional modes.
    let legacy = domctl(&[
        "invite",
        "--domain",
        "lab.r9",
        "--uid",
        "1001",
        "--mode",
        "offline",
        "--ca-priv",
        "ca.key",
        "--peer-pub",
        "00",
        "--serial",
        "7",
        "--edge-cert",
        "edge.cert",
        "--edge-dial",
        "tcp!10.0.0.1!564",
    ]);
    assert!(!legacy.status.success());
    let err = String::from_utf8_lossy(&legacy.stderr);
    assert!(err.contains("expected offline TRUST") || err.contains("expected offline"), "{err}");

    let bad_mode = domctl(&["invite", "legacy", "a", "b"]);
    assert!(!bad_mode.status.success());

    let text = domctl(&["invite", "offline"]).stderr;
    let text = String::from_utf8_lossy(&text);
    assert!(!text.contains("invite-v2"));
    assert!(!text.contains("stage-v2"));
}
