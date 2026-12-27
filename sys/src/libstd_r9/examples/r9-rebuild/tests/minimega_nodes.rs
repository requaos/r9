//! Node-image configuration and generated network-hook checks for the
//! minimega experiments. These are host configuration proofs; live boot
//! acceptance is run separately in the venues.

use std::path::PathBuf;

use r9_nixcfg::{EvaluatedGeneration, StdFsLoader, evaluate_node_config};
use r9_rebuild::generation::{compile_hooks, compile_units};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).ancestors().nth(5).expect("repo root").to_path_buf()
}

fn evaluate_node(name: &str, arch: &str) -> EvaluatedGeneration {
    let path = repo_root().join("gates/minimega/images/nodes").join(format!("{name}.nix"));
    evaluate_node_config(&StdFsLoader, path.to_str().expect("node path"), arch)
        .unwrap_or_else(|err| panic!("{name} ({arch}): {err}"))
}

fn network_hook(evaluated: &EvaluatedGeneration) -> String {
    compile_hooks(&evaluated.spec)
        .into_iter()
        .find(|hook| hook.hook.name.as_deref() == Some("r9-network"))
        .map(|hook| hook.text)
        .unwrap_or_else(|| panic!("{}: no generated r9-network hook", evaluated.spec.sysname))
}

fn assert_common(name: &str, arch: &str, evaluated: &EvaluatedGeneration) {
    assert_eq!(evaluated.spec.sysname, name, "{name} ({arch})");
    assert_eq!(evaluated.spec.domain, "lab.r9", "{name} ({arch})");
    assert!(
        evaluated
            .spec
            .boot_activation
            .pre_activation_commands
            .iter()
            .any(|line| line == &format!("/bin/echo -n {name} > /dev/sysname")),
        "{name} ({arch}) missing pre-activation sysname write"
    );
    for package in [
        "auxtools", "beacon", "bind", "coreutils", "discover", "domctl", "enroll", "factotum",
        "ipconfig", "meshsetup", "nettools", "r9-cc", "rc",
    ] {
        assert!(
            evaluated.spec.environment.system_packages.iter().any(|p| p == package),
            "{name} ({arch}) missing package {package}"
        );
    }
    let units = compile_units(1, evaluated).expect("compile units").units;
    assert!(
        units.iter().any(|unit| unit.id == "r9-cc" && unit.bin == "/bin/r9-cc"),
        "{name} ({arch}) missing r9-cc unit"
    );
    assert_eq!(evaluated.spec.services.cc_agent, "always", "{name} ({arch})");
}

#[test]
fn fossil01_and_cpu_nodes_compile_declared_network_hooks() {
    for arch in ["aarch64", "x86_64"] {
        let fossil = evaluate_node("fossil01", arch);
        assert_common("fossil01", arch, &fossil);
        let hook = network_hook(&fossil);
        for needle in [
            "/bin/bind -a '#l' /net || echo -n",
            "/bin/bind -a '#I' /net || echo -n",
            "/bin/ipconfig loopback /dev/null || echo -n",
            "/bin/ipconfig -6 -h fossil01 ether /net/ether0 || echo 'r9-network: ether0 ipv6 failed'",
            "/bin/ipconfig -6 -h fossil01 ether /net/ether1 add \"10.120.0.10\" \"24\" || echo 'r9-network: ether1 configure failed'",
        ] {
            assert!(hook.contains(needle), "fossil01 ({arch}) hook missing {needle:?}\n{hook}");
        }

        let cpu01 = evaluate_node("cpu01", arch);
        assert_common("cpu01", arch, &cpu01);
        let hook = network_hook(&cpu01);
        let relay = hook
            .find("/bin/echo add \"10.121.0.1\" \"255.255.255.0\" > /net/ipifc/$r9ifc/ctl")
            .unwrap_or_else(|| panic!("cpu01 ({arch}) missing relay address\n{hook}"));
        let pair = hook
            .find("/bin/echo add \"10.120.0.11\" \"255.255.255.0\" > /net/ipifc/$r9ifc/ctl")
            .unwrap_or_else(|| panic!("cpu01 ({arch}) missing pair-share address\n{hook}"));
        assert!(relay < pair, "cpu01 ({arch}) relay address must precede pair-share\n{hook}");
        assert!(hook.contains("/bin/echo bind ether /net/ether0 > /net/ipifc/$r9ifc/ctl"));

        let cpu02 = evaluate_node("cpu02", arch);
        assert_common("cpu02", arch, &cpu02);
        let hook = network_hook(&cpu02);
        for needle in [
            "/bin/echo add \"10.121.0.2\" \"255.255.255.0\" > /net/ipifc/$r9ifc/ctl",
            "/bin/echo add \"10.120.0.12\" \"255.255.255.0\" > /net/ipifc/$r9ifc/ctl",
            "/bin/ipconfig -6 -h cpu02 ether /net/ether1 add \"10.122.0.2\" \"24\" || echo 'r9-network: ether1 configure failed'",
        ] {
            assert!(hook.contains(needle), "cpu02 ({arch}) hook missing {needle:?}\n{hook}");
        }

        let cpu03 = evaluate_node("cpu03", arch);
        assert_common("cpu03", arch, &cpu03);
        let hook = network_hook(&cpu03);
        for needle in [
            "/bin/echo add \"10.122.0.3\" \"255.255.255.0\" > /net/ipifc/$r9ifc/ctl",
            "/bin/echo add \"10.120.0.13\" \"255.255.255.0\" > /net/ipifc/$r9ifc/ctl",
            "/bin/ipconfig -6 -h cpu03 ether /net/ether1 add \"10.123.0.3\" \"24\" || echo 'r9-network: ether1 configure failed'",
        ] {
            assert!(hook.contains(needle), "cpu03 ({arch}) hook missing {needle:?}\n{hook}");
        }

        let cpu04 = evaluate_node("cpu04", arch);
        assert_common("cpu04", arch, &cpu04);
        let hook = network_hook(&cpu04);
        assert!(
            hook.contains(
                "/bin/ipconfig -6 -h cpu04 ether /net/ether0 add \"10.123.0.4\" \"24\" || echo 'r9-network: ether0 configure failed'"
            ),
            "cpu04 ({arch}) hook missing relay address\n{hook}"
        );

        let cpu05 = evaluate_node("cpu05", arch);
        assert_common("cpu05", arch, &cpu05);
        let hook = network_hook(&cpu05);
        assert!(
            hook.contains(
                "/bin/ipconfig -6 -h cpu05 ether /net/ether0 add \"10.120.0.15\" \"24\" || echo 'r9-network: ether0 configure failed'"
            ),
            "cpu05 ({arch}) hook missing pair-share address\n{hook}"
        );
    }
}

#[test]
fn all_canonical_node_images_compile_with_sysname_and_cc_agent() {
    for name in [
        "da01", "fossil01", "venti01", "venti02", "venti03", "cpu01", "cpu02", "cpu03", "cpu04",
        "cpu05", "cpu06", "term01", "term02",
    ] {
        for arch in ["aarch64", "x86_64"] {
            let evaluated = evaluate_node(name, arch);
            assert_common(name, arch, &evaluated);
        }
    }
}
