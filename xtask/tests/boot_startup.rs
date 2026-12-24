//! Boot startup regressions: conditional plumber wait and opt-in timing
//! mark formats/gating for the desktop boot chain.

use std::path::Path;

fn source(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn manifest_declares_plumber(text: &str) -> bool {
    text.lines().any(|line| {
        line.trim().strip_prefix("UNIT ").is_some_and(|rest| {
            rest.split_whitespace().any(|field| field == "id=plumber")
        })
    })
}

fn plumber_wait_needed(manifest: Option<&str>) -> bool {
    match manifest {
        None => true,
        Some(text) => manifest_declares_plumber(text),
    }
}

#[test]
fn termrc_skips_the_plumber_wait_only_when_the_generation_omits_the_unit() {
    let disabled = "# version=1 gen=1 sysname=pi\nUNIT id=rio kind=daemon hash=00 bin=/bin/rio args=\n";
    let enabled = concat!(
        "# version=1 gen=1 sysname=pi\n",
        "UNIT id=plumber kind=daemon hash=00 bin=/bin/plumber args=-m /mnt/plumb\n",
        "UNIT id=rio kind=daemon hash=00 bin=/bin/rio args=\n",
    );
    assert!(!manifest_declares_plumber(disabled));
    assert!(manifest_declares_plumber(enabled));
    assert!(!plumber_wait_needed(Some(disabled)), "disabled plumber skips the wait");
    assert!(plumber_wait_needed(Some(enabled)), "enabled plumber keeps bounded waiting");
    assert!(plumber_wait_needed(None), "legacy/fixture boot keeps bounded waiting");
    assert!(!manifest_declares_plumber(
        "UNIT id=plumber2 kind=daemon hash=00 bin=/bin/plumber2 args=\n"
    ));

    let termrc = source("xtask/fixtures/desktop/termrc");
    for needle in [
        "/cfg/r9/current/service.manifest",
        "^UNIT id=plumber ",
        "coreutils grep -s",
        "if (~ $plumber_wait 1)",
        "/bin/mount $plumbsrv /mnt/plumb",
    ] {
        assert!(termrc.contains(needle), "termrc missing {needle}");
    }
    assert!(!termrc.contains("grep -q"), "coreutils grep has no -q");
    let check = termrc.find("plumber_wait=1").expect("manifest check");
    let guard = termrc.find("if (~ $plumber_wait 1)").expect("wait guard");
    let wait = termrc.find("for (i in 1 2 3 4 5 6 7 8 9 10)").expect("bounded wait");
    assert!(check < guard && guard < wait, "bounded wait is guarded by the manifest check");
}

fn parse_timing_line(line: &str) -> Option<(&str, u64)> {
    let rest = line
        .strip_prefix("boot-timing phase=")
        .or_else(|| line.strip_prefix("rio: timing phase="))?;
    let (phase, ms) = rest.split_once(" ms=")?;
    if phase.is_empty() || !ms.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((phase, ms.parse().ok()?))
}

#[test]
fn boot_timing_lines_are_parseable_and_gated() {
    assert_eq!(parse_timing_line("boot-timing phase=kernel-gpu ms=42"), Some(("kernel-gpu", 42)));
    assert_eq!(
        parse_timing_line("rio: timing phase=rio-first-hardware-frame ms=1234"),
        Some(("rio-first-hardware-frame", 1234))
    );
    assert_eq!(parse_timing_line("boot-timing phase= ms=1"), None);
    assert_eq!(parse_timing_line("boot-timing phase=x ms=abc"), None);
    assert_eq!(parse_timing_line("boot timing phase=x ms=1"), None);

    let kernel = source("aarch64/src/boot_time.rs");
    for needle in [
        "boot_timing=1",
        "boot-timing phase={phase} ms={ms}",
        "AtomicBool",
    ] {
        assert!(kernel.contains(needle), "kernel timing missing {needle}");
    }
    let main = source("aarch64/src/main.rs");
    for phase in [
        "kernel-console",
        "kernel-banner",
        "kernel-initrd",
        "kernel-board-init",
        "kernel-gpu",
        "kernel-v3d-ready",
    ] {
        assert!(main.contains(&format!("boot_time::mark(\"{phase}\")")), "main missing {phase}");
    }

    let fbcons_timing = source("sys/src/libstd_r9/examples/fbcons/src/timing.rs");
    for needle in [
        "R9_BOOT_TIMING",
        "const PREFIX: &str = \"rio: timing\";",
        "phase={phase} ms={ms}",
    ] {
        assert!(fbcons_timing.contains(needle), "fbcons timing missing {needle}");
    }
    assert!(source("sys/src/libstd_r9/examples/fbcons/src/main.rs")
        .contains("fbcons::timing::mark(\"login-first-paint\")"));

    let rio_timing = source("sys/src/libstd_r9/examples/rio/src/timing.rs");
    for needle in [
        "R9_BOOT_TIMING",
        "const PREFIX: &str = \"rio: timing\";",
        "phase={phase} ms={ms}",
    ] {
        assert!(rio_timing.contains(needle), "rio timing missing {needle}");
    }
    let desktop = source("sys/src/libstd_r9/examples/rio/src/desktop.rs");
    for phase in ["rio-config-prepared", "rio-startup-children-spawned"] {
        assert!(desktop.contains(&format!("timing::mark(\"{phase}\")")), "rio missing {phase}");
    }
    let v3d = source("sys/src/libstd_r9/examples/rio/src/desktop/v3d_present.rs");
    assert!(v3d.contains("timing::mark(\"rio-v3d-ready\")"));
    let render = v3d
        .find("self.presenter.render_damaged(&scene, &display_damage)?;")
        .expect("V3D render");
    let frame_mark = v3d.find("timing::mark(\"rio-first-hardware-frame\")").expect("frame mark");
    assert!(render < frame_mark, "first-frame mark fires only after V3D render succeeds");
    assert!(
        !desktop.contains("rio-first-hardware-frame"),
        "software /dev/draw fallback must never emit the hardware-frame mark"
    );

    let rcmain = source("xtask/fixtures/root/rc/lib/rcmain");
    for needle in ["R9_BOOT_TIMING", "phase=activation-ready", "#c/time"] {
        assert!(rcmain.contains(needle), "rcmain timing missing {needle}");
    }
}
