use std::fs;
use std::path::PathBuf;

use inst::installer_route::{
    FallbackReason, GenerationListing, INSTALL_COMPLETE_HEADER, INSTALL_COMPLETE_PATH,
    InstallCompleteMarker, MarkerError, RouteDecision, TornFallback, TornReason, decide_route,
    format_install_complete_marker, is_installer_selection, parse_install_complete_marker,
    probe_route, reentry_detected, selected_generation_from_env,
};

const D1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const D2: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const BAD: &str = "3333333333333333333333333333333333333333333333333333333333333333";

fn marker(generation: &str, digest: &str) -> String {
    format!("{INSTALL_COMPLETE_HEADER}\n{generation}\n{digest}\n")
}

fn gens() -> Vec<GenerationListing> {
    vec![
        GenerationListing::new("gen-0000", None::<&str>),
        GenerationListing::new("gen-0001", Some(D1)),
        GenerationListing::new("gen-0002", Some(D2)),
    ]
}

fn installer_gens() -> Vec<GenerationListing> {
    vec![GenerationListing::new("gen-0000", None::<&str>)]
}

fn temp_root(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "r9-inst-route-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn write_generation(root: &std::path::Path, generation: &str, digest: &str) {
    let dir = root.join("cfg/r9/generations").join(generation);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("digest.blake3"), format!("{digest}\n")).unwrap();
}

fn mark_installer_present(root: &std::path::Path) {
    let dir = root.join("cfg/r9/generations/gen-0000");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("installer.manifest"), "R9INSTALLER01\nmode=full\n").unwrap();
}

#[test]
fn marker_round_trips_and_rejects_malformed_content() {
    let parsed = parse_install_complete_marker(&marker("gen-0001", D1)).unwrap();
    assert_eq!(parsed.generation, "gen-0001");
    assert_eq!(parsed.generation_num, 1);
    assert_eq!(parsed.digest, D1);
    assert_eq!(parsed.render(), marker("gen-0001", D1));
    assert_eq!(format_install_complete_marker(1, D1).unwrap(), marker("gen-0001", D1));
    assert_eq!(format_install_complete_marker(0, D1), None);

    for (text, expected) in [
        ("", MarkerError::MissingHeader),
        ("R9NOPE\ngen-0001\n1111111111111111111111111111111111111111111111111111111111111111\n", MarkerError::BadHeader),
        ("R9INSTALL01\n", MarkerError::MissingGeneration),
        ("R9INSTALL01\ngen-0000\n1111111111111111111111111111111111111111111111111111111111111111\n", MarkerError::BadGeneration("gen-0000".to_owned())),
        ("R9INSTALL01\ngen-1\n1111111111111111111111111111111111111111111111111111111111111111\n", MarkerError::BadGeneration("gen-1".to_owned())),
        ("R9INSTALL01\ngen-0001\n", MarkerError::MissingDigest),
        ("R9INSTALL01\ngen-0001\nnot-a-digest\n", MarkerError::BadDigest),
        ("R9INSTALL01\ngen-0001\n111111111111111111111111111111111111111111111111111111111111111G\n", MarkerError::BadDigest),
        ("R9INSTALL01\ngen-0001\n1111111111111111111111111111111111111111111111111111111111111111\nextra\n", MarkerError::ExtraLines),
    ] {
        assert_eq!(parse_install_complete_marker(text).unwrap_err(), expected, "{text:?}");
    }
    assert_eq!(InstallCompleteMarker::parse(&marker("gen-0012", D2)).unwrap().generation_num, 12);
}

#[test]
fn pristine_first_boot_routes_to_the_installer() {
    let route = decide_route(None, None, &installer_gens(), true, None);
    assert_eq!(route, RouteDecision::FirstBootInstaller);
    assert!(route.starts_installer());
    assert!(!route.is_explicit_reentry());

    // A pristine root with no gen-0000 directory is the legacy path.
    let legacy = decide_route(None, None, &[], false, None);
    assert_eq!(legacy, RouteDecision::Fallback(FallbackReason::LegacyInstallFromConfig));
    assert!(!legacy.starts_installer());
}

#[test]
fn configured_boot_does_not_start_the_installer() {
    let route = decide_route(Some(&marker("gen-0001", D1)), Some("gen-0001\n"), &gens(), true, None);
    assert_eq!(route, RouteDecision::ConfiguredBoot { generation: "gen-0001".to_owned() });
    assert!(!route.starts_installer());
    assert_eq!(route.configured_generation(), Some("gen-0001"));

    // An older configured generation still boots normally when it is the
    // marker-bound generation; a newer generation exists but is not selected.
    let older = decide_route(Some(&marker("gen-0001", D1)), Some("gen-0001"), &gens(), true, None);
    assert_eq!(older, RouteDecision::ConfiguredBoot { generation: "gen-0001".to_owned() });
    assert!(!older.starts_installer());

    // Explicit selection of another configured generation also boots it.
    let selected = decide_route(
        Some(&marker("gen-0001", D1)),
        Some("gen-0001"),
        &gens(),
        true,
        Some("gen-0002"),
    );
    assert_eq!(selected, RouteDecision::ConfiguredBoot { generation: "gen-0002".to_owned() });
    assert!(!selected.starts_installer());
}

#[test]
fn explicit_gen_0000_selection_enters_wizard_without_data_mutation() {
    let root = temp_root("reentry");
    mark_installer_present(&root);
    write_generation(&root, "gen-0001", D1);
    fs::write(root.join("cfg/r9/install-complete"), marker("gen-0001", D1)).unwrap();
    fs::write(root.join("cfg/r9/current"), "gen-0001\n").unwrap();
    fs::write(root.join("user-data"), "keep until confirmed").unwrap();
    let before: Vec<(String, Vec<u8>)> = [
        "cfg/r9/install-complete",
        "cfg/r9/current",
        "user-data",
        "cfg/r9/generations/gen-0001/digest.blake3",
    ]
    .iter()
    .map(|rel| ((*rel).to_owned(), fs::read(root.join(rel)).unwrap()))
    .collect();

    let route = probe_route(&root, Some("gen-0000"));
    assert_eq!(route, RouteDecision::ExplicitInstallerReentry);
    assert!(route.starts_installer());
    assert!(route.is_explicit_reentry());
    assert!(reentry_detected(&root, Some("gen-0000")));
    assert!(is_installer_selection(Some("gen-0000\n")));
    assert!(!is_installer_selection(Some("gen-0001")));

    // Routing is pure: nothing on disk changed.
    for (rel, bytes) in before {
        assert_eq!(fs::read(root.join(&rel)).unwrap(), bytes, "{rel} mutated");
    }
    assert!(root.join("user-data").is_file());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn torn_current_and_install_complete_states_are_distinguished() {
    // Torn pointer without a marker: fall back to installer.
    let torn = decide_route(None, Some("gen-"), &gens(), true, None);
    assert_eq!(
        torn,
        RouteDecision::TornState {
            reason: TornReason::CurrentPointerTorn,
            fallback: TornFallback::StartInstaller,
        }
    );
    assert!(torn.starts_installer());

    // Torn pointer with a valid marker: fall back to the marker-bound configured generation.
    let torn_with_marker =
        decide_route(Some(&marker("gen-0001", D1)), Some(""), &gens(), true, None);
    assert_eq!(
        torn_with_marker,
        RouteDecision::TornState {
            reason: TornReason::CurrentPointerTorn,
            fallback: TornFallback::ConfiguredBoot { generation: "gen-0001".to_owned() },
        }
    );
    assert!(!torn_with_marker.starts_installer());
    assert_eq!(torn_with_marker.configured_generation(), Some("gen-0001"));

    // Valid pointer with no marker: not quietly trusted.
    let no_marker = decide_route(None, Some("gen-0001"), &gens(), true, None);
    assert_eq!(
        no_marker,
        RouteDecision::TornState {
            reason: TornReason::MissingMarkerWithCurrent,
            fallback: TornFallback::StartInstaller,
        }
    );
    assert!(no_marker.starts_installer());

    // Marker binding a different generation than current.
    let mismatch = decide_route(
        Some(&marker("gen-0001", D1)),
        Some("gen-0002"),
        &gens(),
        true,
        None,
    );
    assert_eq!(
        mismatch,
        RouteDecision::TornState {
            reason: TornReason::MarkerCurrentMismatch,
            fallback: TornFallback::ConfiguredBoot { generation: "gen-0001".to_owned() },
        }
    );

    // Marker with the wrong digest for its generation is invalid/torn.
    for (label, text, current) in [
        ("wrong-digest", marker("gen-0001", BAD), Some("gen-0001")),
        ("bad-header", "R9BAD\ngen-0001\n".to_owned() + D1, Some("gen-0001")),
        (
            "empty",
            String::new(),
            Some("gen-0001"),
        ),
        ("missing-gen", marker("gen-0009", D1), Some("gen-0009")),
    ] {
        let route = decide_route(Some(&text), current, &gens(), true, None);
        assert_eq!(
            route,
            RouteDecision::TornState {
                reason: TornReason::MarkerInvalid,
                fallback: TornFallback::StartInstaller,
            },
            "{label}"
        );
        assert!(route.starts_installer(), "{label}");
    }

    // Missing current with a valid marker is torn, but falls back configured.
    let missing_current = decide_route(Some(&marker("gen-0001", D1)), None, &gens(), true, None);
    assert_eq!(
        missing_current,
        RouteDecision::TornState {
            reason: TornReason::CurrentMissing,
            fallback: TornFallback::ConfiguredBoot { generation: "gen-0001".to_owned() },
        }
    );

    // Explicit gen-0000 without an installer generation is torn, not a silent boot.
    let missing_installer = decide_route(
        Some(&marker("gen-0001", D1)),
        Some("gen-0001"),
        &gens(),
        false,
        Some("gen-0000"),
    );
    assert_eq!(
        missing_installer,
        RouteDecision::TornState {
            reason: TornReason::InstallerMissing,
            fallback: TornFallback::ConfiguredBoot { generation: "gen-0001".to_owned() },
        }
    );
}

#[test]
fn legacy_roots_without_installer_generation_keep_their_old_routing() {
    let configured = decide_route(None, Some("gen-0001"), &gens(), false, None);
    assert_eq!(
        configured,
        RouteDecision::Fallback(FallbackReason::LegacyConfiguredBoot {
            generation: "gen-0001".to_owned(),
        })
    );
    assert!(!configured.starts_installer());
    assert_eq!(configured.configured_generation(), Some("gen-0001"));

    let pristine = decide_route(None, None, &[], false, None);
    assert_eq!(pristine, RouteDecision::Fallback(FallbackReason::LegacyInstallFromConfig));

    let torn = decide_route(None, Some("gen-x"), &gens(), false, None);
    assert_eq!(
        torn,
        RouteDecision::TornState {
            reason: TornReason::CurrentPointerTorn,
            fallback: TornFallback::LegacyBoot,
        }
    );
    assert!(!torn.starts_installer());
}

#[test]
fn probe_route_reads_marker_digest_pointer_and_installer_assets() {
    let root = temp_root("probe");
    mark_installer_present(&root);
    write_generation(&root, "gen-0001", D1);
    assert_eq!(probe_route(&root, None), RouteDecision::FirstBootInstaller);

    fs::write(root.join("cfg/r9/current"), "gen-0001\n").unwrap();
    assert_eq!(
        probe_route(&root, None),
        RouteDecision::TornState {
            reason: TornReason::MissingMarkerWithCurrent,
            fallback: TornFallback::StartInstaller,
        }
    );

    fs::write(root.join("cfg/r9/install-complete"), marker("gen-0001", D1)).unwrap();
    assert_eq!(
        probe_route(&root, None),
        RouteDecision::ConfiguredBoot { generation: "gen-0001".to_owned() }
    );
    assert_eq!(probe_route(&root, Some("gen-0000")), RouteDecision::ExplicitInstallerReentry);

    // A tampered digest on disk breaks the marker binding.
    fs::write(root.join("cfg/r9/generations/gen-0001/digest.blake3"), format!("{D2}\n"))
        .unwrap();
    assert_eq!(
        probe_route(&root, None),
        RouteDecision::TornState {
            reason: TornReason::MarkerInvalid,
            fallback: TornFallback::StartInstaller,
        }
    );
    assert_eq!(INSTALL_COMPLETE_PATH, "/cfg/r9/install-complete");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn boot_string_generation_override_accepts_underscore_and_legacy_dotted_keys() {
    let env = |pairs: &[(&str, &str)]| {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        move |key: &str| {
            pairs.iter().find_map(|(name, value)| (name == key).then(|| value.clone()))
        }
    };
    assert_eq!(
        selected_generation_from_env(env(&[("r9_generation", "gen-0002")])).as_deref(),
        Some("gen-0002")
    );
    assert_eq!(
        selected_generation_from_env(env(&[("r9.generation", "gen-0000")])).as_deref(),
        Some("gen-0000")
    );
    assert_eq!(
        selected_generation_from_env(env(&[("r9.generation", "gen-1"), ("r9_generation", "gen-0001")]))
            .as_deref(),
        Some("gen-0001")
    );
    assert_eq!(selected_generation_from_env(env(&[])), None);
}
