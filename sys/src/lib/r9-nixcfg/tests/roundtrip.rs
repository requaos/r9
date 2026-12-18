//! Emitter round-trip over every positive fixture in the parity corpus.

#![forbid(unsafe_code)]

use std::path::Path;

use r9_nixcfg::{
    MemoryLoader, StdFsLoader, emit_configuration_nix, evaluate_node_config,
};

fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(4).expect("repo root").to_path_buf()
}

#[test]
fn emitter_round_trips_every_positive_fixture() {
    let fixtures = repo_root().join("gates/nixcfg/fixtures");
    let mut names: Vec<String> = std::fs::read_dir(&fixtures)
        .expect("fixtures dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("valid-") && name.ends_with(".nix"))
        .collect();
    names.sort();
    for name in names {
        let path = fixtures.join(&name);
        for arch in ["x86_64", "aarch64"] {
            let original =
                evaluate_node_config(&StdFsLoader, path.to_str().unwrap(), arch)
                    .unwrap_or_else(|error| panic!("{name} ({arch}): {error}"));
            let emitted = emit_configuration_nix(&original.spec);
            let mut loader = MemoryLoader::new();
            loader.insert("/cfg/r9/hardware.nix", "{ ... }: { }");
            loader.insert("/cfg/r9/configuration.nix", &emitted);
            let reparsed =
                evaluate_node_config(&loader, "/cfg/r9/configuration.nix", arch)
                    .unwrap_or_else(|error| {
                        panic!("{name} ({arch}) emitted config failed: {error}\n{emitted}")
                    });
            assert_eq!(
                original.spec.to_canonical_json(),
                reparsed.spec.to_canonical_json(),
                "{name} ({arch})\n{emitted}"
            );
        }
    }
}
