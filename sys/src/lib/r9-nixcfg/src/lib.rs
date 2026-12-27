//! `r9-nixcfg` — a total, terminating, side-effect-free evaluator for the
//! documented Plan r9 Nix module subset.
//!
//! The crate is a standalone Cargo workspace, never a member of the kernel
//! workspace.  It depends only on `rnix`, `rowan`, and `blake3`; it performs
//! no network access, no derivations, and no shell execution.

#![forbid(unsafe_code)]

pub use r9_desktop_config;

pub mod emit;
pub mod error;
pub mod eval;
pub mod imports;
pub mod merge;
pub mod parser;
pub mod pkgs;
pub mod rbac_quota;
pub mod schema;
pub mod value;

pub use emit::{
    emit_configuration_nix, emit_frozen_evaluated_nix, format_nix_value, patch_nix_attr_lossless,
};
pub use error::{NixCfgError, SourceSpan};
pub use eval::{
    EmptyFixpoint, Env, EvalBudget, FixpointInterface, deep_eq_forced, evaluate_module_root,
    evaluate_standalone, force_deep, force_value,
};
pub use imports::{
    MemoryLoader, SourceLoader, StdFsLoader, normalize_nix_path, resolve_import_path,
};
pub use merge::ModuleFixpoint;
pub use parser::{parse_nix_source, span_of_offset};
pub use rbac_quota::{RbacQuotaSpec, extract_mesh_rbac};
pub use schema::{
    Arch, AudioRole, AuthorityMode, AuthoritySpec, BootInitrdSpec, CpuRole, DesktopRole, DmzRoles,
    EnrollmentMethod, EnvironmentSpec, FossilRole, GpuRole, HardwareSpec, InitrdProfile, JoinSpec,
    NodeSpec, R9SlRole, ServiceRoles, UnlockPolicy, VentiRole,
};
pub use value::{
    AnnotatedValue, AttrPath, Combinator, NixCallable, NixValue, ParsedFile, Priority,
    SharedSource, Thunk, ThunkRef, ThunkState,
};

/// The result of evaluating and validating one node configuration.
#[derive(Clone, Debug)]
pub struct EvaluatedGeneration {
    pub spec: NodeSpec,
    pub raw_merged: NixValue,
    /// BLAKE3 of the canonical JSON normal form.  It is stable across
    /// whitespace, import order, and evaluator implementation.
    pub generation_blake3: String,
    /// A self-contained `evaluated.nix` with every import resolved inline.
    pub frozen_nix: String,
}

/// Evaluates an entry `.nix` configuration and all transitive static
/// imports, applies the declared defaults, validates every cross-role
/// invariant, and produces the canonical `NodeSpec` plus the generation
/// digest.
pub fn evaluate_node_config(
    loader: &dyn SourceLoader,
    entry_path: &str,
    default_arch: &str,
) -> Result<EvaluatedGeneration, NixCfgError> {
    let mut fixpoint = ModuleFixpoint::load_closure(loader, entry_path, default_arch)?;
    let raw_merged = fixpoint.evaluate_all()?;
    let spec = NodeSpec::from_evaluated_nix(&raw_merged, default_arch)?;
    let canonical_json = spec.to_canonical_json();
    let generation_blake3 = blake3::hash(canonical_json.as_bytes()).to_hex().to_string();
    let frozen_nix = emit_frozen_evaluated_nix(&raw_merged, &generation_blake3);
    Ok(EvaluatedGeneration { spec, raw_merged, generation_blake3, frozen_nix })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(4).expect("repo root").to_path_buf()
    }

    #[test]
    fn evaluates_a_complete_node_and_hashes_canonical_json() {
        let mut loader = MemoryLoader::new();
        loader.insert(
            "/cfg/r9/configuration.nix",
            r#"
            { config, lib, ... }:
            {
              networking = { sysname = "desk"; domain = "glenda.r9"; };
              mesh.authority = {
                enable = true;
                mode = "standalone";
                rootCaPub = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
              };
              services.venti = {
                enable = true;
                arenas = [ "/dev/nvme0n1/arenas0" ];
                index = [ "/dev/nvme0n1/isect0" ];
              };
              services.fossil = {
                enable = true;
                partition = "/dev/nvme0n1/fossil";
              };
              services.cpu.enable = true;
              services.gpu.enable = true;
              services.desktop.enable = true;
              system.stateVersion = "2026.12";
            }
            "#,
        );
        let first =
            evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64").expect("config");
        let second =
            evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64").expect("config");
        assert_eq!(first.spec.sysname, "desk");
        assert_eq!(first.spec.to_canonical_json(), second.spec.to_canonical_json());
        assert_eq!(first.generation_blake3, second.generation_blake3);
        assert_eq!(first.generation_blake3.len(), 64);
        assert_eq!(
            first.generation_blake3,
            blake3::hash(first.spec.to_canonical_json().as_bytes()).to_hex().to_string()
        );
    }

    #[test]
    fn evaluation_is_independent_of_import_whitespace() {
        let mut compact = MemoryLoader::new();
        compact.insert(
            "/cfg/r9/configuration.nix",
            r#"{ ... }: { networking.sysname = "node"; networking.domain = "acme.r9"; mesh.authority.enable = true; system.stateVersion = "2026.12"; }"#,
        );
        let mut spaced = MemoryLoader::new();
        spaced.insert(
            "/cfg/r9/configuration.nix",
            r#"
            { ... }:
            {
              networking = {
                sysname = "node";
                domain = "acme.r9";
              };
              mesh.authority.enable = true;
              system.stateVersion = "2026.12";
            }
            "#,
        );
        let a = evaluate_node_config(&compact, "/cfg/r9/configuration.nix", "x86_64").unwrap();
        let b = evaluate_node_config(&spaced, "/cfg/r9/configuration.nix", "x86_64").unwrap();
        assert_eq!(a.generation_blake3, b.generation_blake3);
    }

    #[test]
    fn shared_valid_fixtures_evaluate_for_both_architectures() {
        let root = repo_root();
        let loader = StdFsLoader;
        for fixture in [
            "gates/nixcfg/fixtures/valid-1a-seed-da.nix",
            "gates/nixcfg/fixtures/valid-1b-standalone.nix",
            "gates/nixcfg/fixtures/valid-2-join-gpu.nix",
            "gates/nixcfg/fixtures/valid-dmz-enroll.nix",
            "gates/nixcfg/fixtures/valid-desktop-disabled-custom.nix",
            "gates/nixcfg/fixtures/valid-desktop-bounds-max.nix",
            "gates/nixcfg/fixtures/valid-desktop-long-paths.nix",
            "gates/nixcfg/fixtures/valid-desktop-merge.nix",
            "gates/nixcfg/fixtures/valid-hardware-defaults.nix",
            "gates/nixcfg/fixtures/valid-hardware-virt.nix",
            "gates/nixcfg/fixtures/valid-hardware-q35.nix",
            "gates/nixcfg/fixtures/valid-hardware-raspi4b.nix",
            "gates/nixcfg/fixtures/valid-hardware-raspi4b-stripped.nix",
            "gates/nixcfg/fixtures/valid-hardware-orangepi5pro.nix",
            "gates/nixcfg/fixtures/valid-hardware-extra.nix",
        ] {
            let path = root.join(fixture);
            for arch in ["x86_64", "aarch64"] {
                evaluate_node_config(&loader, path.to_str().unwrap(), arch)
                    .unwrap_or_else(|err| panic!("{fixture} ({arch}): {err}"));
            }
        }
    }

    #[test]
    fn shared_negative_fixtures_report_the_documented_codes() {
        let root = repo_root();
        let loader = StdFsLoader;
        for (fixture, expected) in [
            ("gates/nixcfg/fixtures/invalid-dmz-leak.nix", "E_DMZ_PRIVILEGE_LEAK"),
            ("gates/nixcfg/fixtures/invalid-inline-psk.nix", "E_INLINE_SECRET_FORBIDDEN"),
            ("gates/nixcfg/fixtures/invalid-venti-missing.nix", "E_FOSSIL_MISSING_LOCAL_VENTI"),
            ("gates/nixcfg/fixtures/invalid-desktop-first-all.nix", "E_DESKTOP_PATH"),
            (
                "gates/nixcfg/fixtures/invalid-desktop-binding-conflict.nix",
                "E_DESKTOP_BINDING_CONFLICT",
            ),
            ("gates/nixcfg/fixtures/invalid-desktop-scroll-zero.nix", "E_DESKTOP_SCROLL"),
            ("gates/nixcfg/fixtures/invalid-desktop-disabled.nix", "E_DESKTOP_COLOR"),
            ("gates/nixcfg/fixtures/invalid-desktop-binding-113.nix", "E_DESKTOP_BINDING_CONFLICT"),
            ("gates/nixcfg/fixtures/invalid-hw-platform-arch.nix", "E_HW_PLATFORM_ARCH"),
            ("gates/nixcfg/fixtures/invalid-hw-driver-arch.nix", "E_HW_DRIVER_ARCH"),
            ("gates/nixcfg/fixtures/invalid-hw-dep-usb-hid.nix", "E_HW_DRIVER_DEP"),
            ("gates/nixcfg/fixtures/invalid-hw-dep-yt6801.nix", "E_HW_DRIVER_DEP"),
            ("gates/nixcfg/fixtures/invalid-hw-dep-brcmfmac.nix", "E_HW_DRIVER_DEP"),
            ("gates/nixcfg/fixtures/invalid-hw-unknown-feature.nix", "E_HW_UNKNOWN_FEATURE"),
        ] {
            let path = root.join(fixture);
            for arch in ["x86_64", "aarch64"] {
                let err = evaluate_node_config(&loader, path.to_str().unwrap(), arch)
                    .expect_err("negative fixture must fail");
                assert_eq!(err.schema_code(), Some(expected), "{fixture} ({arch}) reported {err}");
            }
        }
    }
}
