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
