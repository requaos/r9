#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use r9_nixcfg::{StdFsLoader, evaluate_node_config};
use serde_json::Value;

pub const POSITIVE_FIXTURES: &[&str] = &[
    "valid-1a-seed-da.nix",
    "valid-1b-standalone.nix",
    "valid-2-join-gpu.nix",
    "valid-terminal-min.nix",
    "valid-fossil01.nix",
    "valid-venti01.nix",
    "valid-cpu01.nix",
    "valid-dmz-enroll.nix",
    "fleet-acme/da01.nix",
    "fleet-acme/fossil01.nix",
    "fleet-acme/venti01.nix",
    "fleet-acme/cpu01.nix",
    "fleet-acme/enroll01.nix",
    "valid-desktop-explicit-defaults.nix",
    "valid-desktop-disabled-custom.nix",
    "valid-desktop-preset-dark.nix",
    "valid-desktop-preset-light.nix",
    "valid-desktop-colors-all.nix",
    "valid-desktop-bounds-min.nix",
    "valid-desktop-bounds-max.nix",
    "valid-desktop-font-size-min.nix",
    "valid-desktop-long-paths.nix",
    "valid-desktop-plan9-font.nix",
    "valid-desktop-bindings-aliases.nix",
    "valid-desktop-bindings-112.nix",
    "valid-desktop-merge.nix",
    "valid-desktop-wheel-off.nix",
    "valid-desktop-startup-windows.nix",
    "valid-pkgs-layers.nix",
    "valid-desktop-mig-autowire.nix",
    "valid-boot-storage-full.nix",
    "valid-net-time-env.nix",
    "valid-sec-roads-mig.nix",
    "valid-bar-webfs-upas.nix",
    "valid-git-toolchain-users.nix",
    "valid-toolchain-cranelift.nix",
    "valid-toolchain-llvm-clang.nix",
    "valid-toolchain-pkgs-select.nix",
    "valid-service-enable-coverage.nix",
    "valid-desktop-ttf-font.nix",
    "valid-desktop-modern.nix",
    "valid-desktop-modern-3d.nix",
    "valid-desktop-appearance-all.nix",
    "valid-programs-rc-starship.nix",
    "valid-starship-desktop.nix",
    "valid-gfx05.nix",
    "valid-launch-base-hooks.nix",
    "valid-arch-x86_64.nix",
    "valid-arch-aarch64.nix",
    "valid-hardware-defaults.nix",
    "valid-hardware-virt.nix",
    "valid-hardware-q35.nix",
    "valid-hardware-raspi4b.nix",
    "valid-hardware-raspi4b-stripped.nix",
    "valid-hardware-orangepi5pro.nix",
    "valid-hardware-extra.nix",
    "valid-desktop-ornaments-enabled.nix",
    "valid-desktop-ornaments-bounds.nix",
    "valid-desktop-ornaments-dormant.nix",
    "valid-mesh-rbac-quotas.nix",
];

pub const NEGATIVE_FIXTURES: &[(&str, &str)] = &[
    ("invalid-dmz-leak.nix", "E_DMZ_PRIVILEGE_LEAK"),
    ("invalid-inline-psk.nix", "E_INLINE_SECRET_FORBIDDEN"),
    ("invalid-venti-missing.nix", "E_FOSSIL_MISSING_LOCAL_VENTI"),
    ("invalid-sysname.nix", "E_INVALID_SYSNAME"),
    ("invalid-topology-conflict.nix", "E_TOPOLOGY_CONFLICT"),
    ("invalid-topology-unset.nix", "E_TOPOLOGY_UNSET"),
    ("invalid-ed25519-pub.nix", "E_INVALID_ED25519_PUB_HEX"),
    ("invalid-token-file.nix", "E_MISSING_TOKEN_FILE"),
    ("invalid-venti-partitions.nix", "E_VENTI_MISSING_PARTITIONS"),
    ("invalid-fossil-partition.nix", "E_FOSSIL_MISSING_PARTITION"),
    ("invalid-dmz-mode.nix", "E_DMZ_REQUIRES_SUBORDINATE_MODE"),
    ("invalid-argv-limit.nix", "E_ARGV_LIMIT_128B"),
    ("invalid-hook-name.nix", "E_HOOK_NAME"),
    ("invalid-hook-reference.nix", "E_HOOK_REFERENCE"),
    ("invalid-desktop-image-relative.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-image-root.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-image-dotdot.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-image-dot.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-image-empty-component.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-image-trailing-slash.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-image-control.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-image-1025.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-fit.nix", "E_DESKTOP_FIT"),
    ("invalid-desktop-fit-case.nix", "E_DESKTOP_FIT"),
    ("invalid-desktop-bg-color.nix", "E_DESKTOP_COLOR"),
    ("invalid-desktop-preset.nix", "E_DESKTOP_PRESET"),
    ("invalid-desktop-role-color-7.nix", "E_DESKTOP_COLOR"),
    ("invalid-desktop-role-color-name.nix", "E_DESKTOP_COLOR"),
    ("invalid-desktop-role-color-nonhex.nix", "E_DESKTOP_COLOR"),
    ("invalid-desktop-border-17.nix", "E_DESKTOP_BORDER"),
    ("invalid-desktop-border-negative.nix", "E_DESKTOP_BORDER"),
    ("invalid-desktop-window-radius-257.nix", "E_DESKTOP_RADIUS"),
    ("invalid-desktop-window-radius-negative.nix", "E_DESKTOP_RADIUS"),
    ("invalid-desktop-menu-radius-65.nix", "E_DESKTOP_RADIUS"),
    ("invalid-desktop-menu-radius-negative.nix", "E_DESKTOP_RADIUS"),
    ("invalid-desktop-item-radius-33.nix", "E_DESKTOP_RADIUS"),
    ("invalid-desktop-item-gap-17.nix", "E_DESKTOP_MENU_LAYOUT"),
    ("invalid-desktop-item-gap-negative.nix", "E_DESKTOP_MENU_LAYOUT"),
    ("invalid-desktop-item-inset-17.nix", "E_DESKTOP_MENU_LAYOUT"),
    ("invalid-desktop-item-inset-negative.nix", "E_DESKTOP_MENU_LAYOUT"),
    ("invalid-desktop-item-bevel-thickness-0.nix", "E_DESKTOP_BEVEL"),
    ("invalid-desktop-item-bevel-thickness-9.nix", "E_DESKTOP_BEVEL"),
    ("invalid-desktop-track-radius-33.nix", "E_DESKTOP_RADIUS"),
    ("invalid-desktop-thumb-radius-33.nix", "E_DESKTOP_RADIUS"),
    ("invalid-desktop-window-bevel-border-0.nix", "E_DESKTOP_BORDER"),
    ("invalid-desktop-window-bevel-border-1.nix", "E_DESKTOP_BORDER"),
    ("invalid-desktop-menu-item-bg-color.nix", "E_DESKTOP_COLOR"),
    ("invalid-desktop-first-appearance-shadow.nix", "E_DESKTOP_RADIUS"),
    ("invalid-desktop-first-bevel-border.nix", "E_DESKTOP_BORDER"),
    ("invalid-desktop-first-window-menu-radius.nix", "E_DESKTOP_RADIUS"),
    ("invalid-desktop-shadow-offset-129.nix", "E_DESKTOP_SHADOW"),
    ("invalid-desktop-shadow-offset-y-129.nix", "E_DESKTOP_SHADOW"),
    ("invalid-desktop-shadow-radius-65.nix", "E_DESKTOP_SHADOW"),
    ("invalid-desktop-shadow-spread-33.nix", "E_DESKTOP_SHADOW"),
    ("invalid-desktop-shadow-color.nix", "E_DESKTOP_COLOR"),
    ("invalid-desktop-shadow-opacity-101.nix", "E_DESKTOP_OPACITY"),
    ("invalid-desktop-window-opacity.nix", "E_DESKTOP_OPACITY"),
    ("invalid-desktop-font-source.nix", "E_DESKTOP_FONT_SOURCE"),
    ("invalid-desktop-font-family.nix", "E_DESKTOP_FONT_SOURCE"),
    ("invalid-desktop-font-builtin-path.nix", "E_DESKTOP_FONT_SOURCE"),
    ("invalid-desktop-font-plan9-null.nix", "E_DESKTOP_FONT_SOURCE"),
    ("invalid-desktop-font-plan9-suffix.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-font-size-5.nix", "E_DESKTOP_FONT_METRICS"),
    ("invalid-desktop-font-size-97.nix", "E_DESKTOP_FONT_METRICS"),
    ("invalid-desktop-font-scale-0.nix", "E_DESKTOP_FONT_METRICS"),
    ("invalid-desktop-font-scale-7.nix", "E_DESKTOP_FONT_METRICS"),
    ("invalid-desktop-font-line-spacing-33.nix", "E_DESKTOP_FONT_METRICS"),
    ("invalid-desktop-font-padding-negative.nix", "E_DESKTOP_FONT_METRICS"),
    ("invalid-desktop-font-weight.nix", "E_DESKTOP_FONT_WEIGHT"),
    ("invalid-desktop-binding-order.nix", "E_DESKTOP_BINDING"),
    ("invalid-desktop-binding-wheel.nix", "E_DESKTOP_BINDING"),
    ("invalid-desktop-binding-repeat.nix", "E_DESKTOP_BINDING"),
    ("invalid-desktop-binding-target-order.nix", "E_DESKTOP_BINDING"),
    ("invalid-desktop-binding-uppercase.nix", "E_DESKTOP_BINDING"),
    ("invalid-desktop-binding-no-equals.nix", "E_DESKTOP_BINDING"),
    ("invalid-desktop-binding-no-button.nix", "E_DESKTOP_BINDING"),
    ("invalid-desktop-binding-empty-target.nix", "E_DESKTOP_BINDING"),
    ("invalid-desktop-binding-whitespace.nix", "E_DESKTOP_BINDING"),
    ("invalid-desktop-binding-double-equals.nix", "E_DESKTOP_BINDING"),
    ("invalid-desktop-binding-duplicate.nix", "E_DESKTOP_BINDING_CONFLICT"),
    ("invalid-desktop-binding-conflict.nix", "E_DESKTOP_BINDING_CONFLICT"),
    ("invalid-desktop-binding-113.nix", "E_DESKTOP_BINDING_CONFLICT"),
    ("invalid-desktop-chord-window-251.nix", "E_DESKTOP_CHORD_TIMING"),
    ("invalid-desktop-chord-slop-33.nix", "E_DESKTOP_CHORD_TIMING"),
    ("invalid-desktop-scroll-zero.nix", "E_DESKTOP_SCROLL"),
    ("invalid-desktop-scroll-negative.nix", "E_DESKTOP_SCROLL"),
    ("invalid-desktop-scroll-string.nix", "E_DESKTOP_SCROLL"),
    ("invalid-desktop-startup-command.nix", "E_DESKTOP_STARTUP_WINDOW"),
    ("invalid-desktop-startup-x-offset.nix", "E_DESKTOP_STARTUP_WINDOW"),
    ("invalid-desktop-startup-width-percent.nix", "E_DESKTOP_STARTUP_WINDOW"),
    ("invalid-desktop-startup-label.nix", "E_DESKTOP_STARTUP_WINDOW"),
    ("invalid-desktop-startup-workspace.nix", "E_DESKTOP_STARTUP_WINDOW"),
    ("invalid-desktop-startup-count.nix", "E_DESKTOP_STARTUP_WINDOW"),
    ("invalid-desktop-startup-first-order.nix", "E_DESKTOP_BORDER"),
    ("invalid-desktop-disabled.nix", "E_DESKTOP_COLOR"),
    ("invalid-desktop-first-all.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-first-fit-color.nix", "E_DESKTOP_FIT"),
    ("invalid-desktop-first-bgcolor-preset.nix", "E_DESKTOP_COLOR"),
    ("invalid-desktop-first-preset-role.nix", "E_DESKTOP_PRESET"),
    ("invalid-desktop-first-role-border.nix", "E_DESKTOP_COLOR"),
    ("invalid-desktop-first-border-shadow.nix", "E_DESKTOP_BORDER"),
    ("invalid-desktop-first-shadow-color.nix", "E_DESKTOP_SHADOW"),
    ("invalid-desktop-first-shadow-color-opacity.nix", "E_DESKTOP_COLOR"),
    ("invalid-desktop-first-opacity-font.nix", "E_DESKTOP_OPACITY"),
    ("invalid-desktop-first-family-path.nix", "E_DESKTOP_FONT_SOURCE"),
    ("invalid-desktop-first-path-builtin.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-first-plan9-null-metrics.nix", "E_DESKTOP_FONT_SOURCE"),
    ("invalid-desktop-first-suffix-metrics.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-first-metrics-weight.nix", "E_DESKTOP_FONT_METRICS"),
    ("invalid-desktop-first-weight-binding.nix", "E_DESKTOP_FONT_WEIGHT"),
    ("invalid-desktop-first-syntax-duplicate.nix", "E_DESKTOP_BINDING"),
    ("invalid-desktop-first-conflict-chord.nix", "E_DESKTOP_BINDING_CONFLICT"),
    ("invalid-desktop-first-chord-scroll.nix", "E_DESKTOP_CHORD_TIMING"),
    ("invalid-pkg-unknown.nix", "E_UNKNOWN_PKG"),
    ("invalid-initrd-forbidden-pkg.nix", "E_INITRD_FORBIDDEN_PKG"),
    ("invalid-source-tree-pkg.nix", "E_SOURCE_TREE_INVALID_PKG"),
    ("invalid-boot-root-missing-dev.nix", "E_BOOT_ROOT_DEVICE_REQUIRED"),
    ("invalid-venti-budget-low.nix", "E_VENTI_BUDGET_MIN"),
    ("invalid-env-var-name.nix", "E_ENV_VAR_NAME"),
    ("invalid-sec-rbac-missing-policy.nix", "E_RBAC_POLICY_REQUIRED"),
    ("invalid-roads-missing-issuer.nix", "E_ROADS_ISSUER_REQUIRED"),
    ("invalid-discover-timeout-order.nix", "E_DISCOVER_TIMEOUT_ORDER"),
    ("invalid-mig-rounds.nix", "E_MIG_ROUNDS_RANGE"),
    ("invalid-bar-pos.nix", "E_DESKTOP_BAR_POS"),
    ("invalid-webfs-redirects.nix", "E_WEBFS_REDIRECTS"),
    ("invalid-git-geometric.nix", "E_GIT_GEOMETRIC_FACTOR"),
    ("invalid-user-pkg.nix", "E_UNKNOWN_PKG"),
    ("invalid-initrd-toolchain-pkg.nix", "E_INITRD_FORBIDDEN_PKG"),
    ("invalid-source-tree-toolchain-pkg.nix", "E_SOURCE_TREE_INVALID_PKG"),
    ("invalid-pkg-toolchain-unknown.nix", "E_UNKNOWN_PKG"),
    ("invalid-desktop-font-ttf-null.nix", "E_DESKTOP_FONT_SOURCE"),
    ("invalid-desktop-font-ttf-suffix.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-font-fallback-suffix.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-font-fallback-count.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-font-fallback-path.nix", "E_DESKTOP_PATH"),
    ("invalid-rc-line-editor.nix", "E_RC_LINE_EDITOR"),
    ("invalid-rc-color.nix", "E_RC_COLOR"),
    ("invalid-rc-path.nix", "E_RC_PATH"),
    ("invalid-rc-history-path.nix", "E_RC_PATH"),
    ("invalid-rc-suggest-source.nix", "E_RC_SUGGEST_SOURCE"),
    ("invalid-rc-history-limit.nix", "E_RC_HISTORY_LIMIT"),
    ("invalid-starship-mode.nix", "E_STARSHIP_MODE"),
    ("invalid-starship-preset.nix", "E_STARSHIP_PRESET"),
    ("invalid-starship-path.nix", "E_STARSHIP_PATH"),
    ("invalid-starship-toml.nix", "E_STARSHIP_TOML"),
    ("invalid-starship-timeout.nix", "E_STARSHIP_TIMEOUT"),
    ("invalid-starship-palette.nix", "E_STARSHIP_PALETTE"),
    ("invalid-starship-color.nix", "E_STARSHIP_COLOR"),
    ("invalid-starship-module.nix", "E_STARSHIP_MODULE"),
    ("invalid-starship-module-range.nix", "E_STARSHIP_MODULE"),
    ("invalid-hw-platform-arch.nix", "E_HW_PLATFORM_ARCH"),
    ("invalid-hw-driver-arch.nix", "E_HW_DRIVER_ARCH"),
    ("invalid-hw-dep-usb-hid.nix", "E_HW_DRIVER_DEP"),
    ("invalid-hw-dep-yt6801.nix", "E_HW_DRIVER_DEP"),
    ("invalid-hw-dep-brcmfmac.nix", "E_HW_DRIVER_DEP"),
    ("invalid-hw-unknown-feature.nix", "E_HW_UNKNOWN_FEATURE"),
    ("invalid-desktop-ornaments-dwell-negative.nix", "E_DESKTOP_ORNAMENT_TIMING"),
    ("invalid-desktop-ornaments-dwell-high.nix", "E_DESKTOP_ORNAMENT_TIMING"),
    ("invalid-desktop-ornaments-tick-zero.nix", "E_DESKTOP_ORNAMENT_TIMING"),
    ("invalid-desktop-ornaments-tick-high.nix", "E_DESKTOP_ORNAMENT_TIMING"),
    ("invalid-desktop-ornaments-theme.nix", "E_DESKTOP_ORNAMENT_THEME"),
    ("invalid-desktop-ornaments-pillar-ledges.nix", "E_DESKTOP_ORNAMENT_PILLAR"),
    ("invalid-desktop-ornaments-pillar-fade.nix", "E_DESKTOP_ORNAMENT_PILLAR"),
    ("invalid-desktop-ornaments-first-timing-theme.nix", "E_DESKTOP_ORNAMENT_TIMING"),
    ("invalid-desktop-ornaments-first-tick-theme.nix", "E_DESKTOP_ORNAMENT_TIMING"),
    ("invalid-desktop-ornaments-first-theme-pillar.nix", "E_DESKTOP_ORNAMENT_THEME"),
    ("invalid-desktop-ornaments-first-pillar-startup.nix", "E_DESKTOP_ORNAMENT_PILLAR"),
    ("invalid-desktop-ornaments-first-scroll-timing.nix", "E_DESKTOP_SCROLL"),
    ("invalid-desktop-ornaments-disabled.nix", "E_DESKTOP_ORNAMENT_THEME"),
];

/// Native type / unknown-option rejections, kept out of the coded negative corpus.
pub const ISOLATED_FIXTURES: &[&str] = &[
    "isolated/type-border-string.nix",
    "isolated/type-color-int.nix",
    "isolated/type-bindings-string.nix",
    "isolated/type-scroll-bool.nix",
    "isolated/type-wheel-enable-string.nix",
    "isolated/type-shadow-enable-string.nix",
    "isolated/type-image-path-literal.nix",
    "isolated/unknown-background-key.nix",
    "isolated/unknown-theme-key.nix",
    "isolated/unknown-color-role.nix",
    "isolated/unknown-shadow-key.nix",
    "isolated/unknown-font-key.nix",
    "isolated/unknown-input-key.nix",
    "isolated/unknown-scroll-key.nix",
    "isolated/unknown-wheel-key.nix",
    "isolated/unknown-desktop-key.nix",
    "isolated/unknown-shadow-key-false-mkif.nix",
    "isolated/unknown-theme-key-false-mkif.nix",
    "isolated/unknown-color-role-false-mkif.nix",
    "isolated/unknown-theme-key-false-ancestor-mkif.nix",
    "isolated/type-window-radius-string.nix",
    "isolated/type-window-bevel-string.nix",
    "isolated/type-menu-radius-string.nix",
    "isolated/type-menu-gap-string.nix",
    "isolated/type-item-bevel-thickness-string.nix",
    "isolated/type-scrollbar-radius-string.nix",
    "isolated/unknown-window-key.nix",
    "isolated/unknown-menu-key.nix",
    "isolated/unknown-item-bevel-key.nix",
    "isolated/unknown-scrollbar-key.nix",
    "isolated/unknown-ornaments-key.nix",
    "isolated/type-ornaments-enable-string.nix",
    "isolated/type-ornaments-dwell-string.nix",
    "isolated/type-ornaments-tick-bool.nix",
    "isolated/type-ornaments-theme-int.nix",
    "isolated/type-ornaments-pillar-ledges-bool.nix",
    "isolated/type-ornaments-pillar-fade-int.nix",
    "isolated/type-ornaments-vine-sway-string.nix",
];

pub const FLEET_NODES: &[&str] = &["cpu01", "da01", "enroll01", "fossil01", "venti01"];

pub const FLEET_NEGATIVE_CASES: &[(&str, &str)] = &[
    ("no-authority", "E_FLEET_NO_AUTHORITY"),
    ("duplicate-sysname", "E_FLEET_DUP_SYSNAME"),
    ("duplicate-ipv4", "E_FLEET_DUP_IPV4"),
    ("domain-mismatch", "E_FLEET_DOMAIN_MISMATCH"),
    ("authority-pin-mismatch", "E_FLEET_CA_PIN_MISMATCH"),
    ("join-pin-mismatch", "E_FLEET_CA_PIN_MISMATCH"),
    ("unknown-group", "E_FLEET_UNKNOWN_GROUP"),
    ("orphan-fossil", "E_FLEET_NO_VENTI_PROVIDER"),
];

const ARCHES: &[&str] = &["x86_64", "aarch64"];

static NIX_GATE: Mutex<()> = Mutex::new(());

fn lock_nix_gate() -> MutexGuard<'static, ()> {
    NIX_GATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Debug)]
pub struct ParityReport {
    pub positive: usize,
    pub negative: usize,
    pub fleet_nodes: usize,
    pub fleet_negative: usize,
    pub matrix_elapsed_ms: u128,
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("tools/nixcfg-parity is two levels below the repo root")
        .to_path_buf()
}

pub fn run_parity_gate() -> Result<ParityReport, String> {
    let _guard = lock_nix_gate();
    let root = repo_root();
    let flake_dir = root.join("gates/nixcfg");
    let fixtures_dir = flake_dir.join("fixtures");
    let loader = StdFsLoader;

    let matrix_start = Instant::now();
    let parity = nix_eval(&root, "")?;
    let matrix_elapsed_ms = matrix_start.elapsed().as_millis();

    let matrix = parity.get("matrix").ok_or_else(|| "parity.matrix: missing output".to_owned())?;
    let fleet = parity.get("fleet").ok_or_else(|| "parity.fleet: missing output".to_owned())?;
    let fleet_negative = parity
        .get("fleetNegative")
        .ok_or_else(|| "parity.fleetNegative: missing output".to_owned())?;

    let mut report = ParityReport {
        positive: 0,
        negative: 0,
        fleet_nodes: 0,
        fleet_negative: 0,
        matrix_elapsed_ms,
    };

    for arch in ARCHES {
        let arch_matrix = matrix
            .get(*arch)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("matrix.{arch}: missing object"))?;
        let nix_positive = arch_matrix
            .get("positive")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("matrix.{arch}.positive: missing object"))?;
        let nix_negative = arch_matrix
            .get("negative")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("matrix.{arch}.negative: missing object"))?;

        exact_keys(
            &format!("matrix.{arch}.positive"),
            nix_positive.keys().map(String::as_str),
            POSITIVE_FIXTURES.iter().copied(),
        )?;
        exact_keys(
            &format!("matrix.{arch}.negative"),
            nix_negative.keys().map(String::as_str),
            NEGATIVE_FIXTURES.iter().map(|(name, _)| *name),
        )?;

        for name in POSITIVE_FIXTURES {
            let fixture = fixtures_dir.join(name);
            let fixture_str = fixture
                .to_str()
                .ok_or_else(|| format!("fixture path is not UTF-8: {}", fixture.display()))?;
            let evaluated = evaluate_node_config(&loader, fixture_str, arch)
                .map_err(|error| format!("[RUST FAIL] {name} ({arch}): {error}"))?;
            let rust_json = evaluated.spec.to_canonical_json();
            let nix_json = nix_positive
                .get(*name)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("matrix.{arch}.positive.{name}: missing string"))?;

            if rust_json != nix_json {
                return Err(parity_diff(name, arch, &rust_json, nix_json));
            }

            let digest = evaluated
                .generation_blake3
                .get(..16)
                .ok_or_else(|| format!("short generation digest for {name} ({arch})"))?;
            println!("  [PARITY GREEN] {name} ({arch}) -> BLAKE3 {digest}");
            report.positive += 1;
        }

        for (name, expected_code) in NEGATIVE_FIXTURES {
            let fixture = fixtures_dir.join(name);
            let fixture_str = fixture
                .to_str()
                .ok_or_else(|| format!("fixture path is not UTF-8: {}", fixture.display()))?;

            match evaluate_node_config(&loader, fixture_str, arch) {
                Ok(_) => {
                    return Err(format!(
                        "[RUST FALSE PASS] {name} ({arch}) unexpectedly succeeded; expected [{expected_code}]"
                    ));
                }
                Err(error) if error.schema_code() == Some(*expected_code) => {}
                Err(error) => {
                    return Err(format!(
                        "[RUST CODE MISMATCH] {name} ({arch}): expected [{expected_code}], got {error}"
                    ));
                }
            }

            let entry = nix_negative
                .get(*name)
                .and_then(Value::as_object)
                .ok_or_else(|| format!("matrix.{arch}.negative.{name}: missing object"))?;
            let success = entry
                .get("success")
                .and_then(Value::as_bool)
                .ok_or_else(|| format!("matrix.{arch}.negative.{name}.success: missing bool"))?;
            if success {
                return Err(format!(
                    "[NIX FALSE PASS] {name} ({arch}) unexpectedly succeeded; expected [{expected_code}]"
                ));
            }

            let codes = entry
                .get("codes")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("matrix.{arch}.negative.{name}.codes: missing list"))?;
            let codes: Vec<&str> = codes.iter().filter_map(Value::as_str).collect();
            if codes.len() != 1 || codes[0] != *expected_code {
                return Err(format!(
                    "[NIX CODE MISMATCH] {name} ({arch}): expected [{expected_code}], got {codes:?}"
                ));
            }

            println!("  [TRAP GREEN]   {name} ({arch}) -> rejected with [{expected_code}]");
            report.negative += 1;
        }
    }

    for arch in ARCHES {
        let nix_fleet = fleet
            .get(*arch)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("fleet.{arch}: missing object"))?;

        for node in FLEET_NODES {
            let fixture = fixtures_dir.join(format!("fleet-acme/{node}.nix"));
            let fixture_str = fixture
                .to_str()
                .ok_or_else(|| format!("fixture path is not UTF-8: {}", fixture.display()))?;
            let evaluated = evaluate_node_config(&loader, fixture_str, arch)
                .map_err(|error| format!("[RUST FAIL] fleet-acme/{node}.nix ({arch}): {error}"))?;
            let rust_json = evaluated.spec.to_canonical_json();
            let nix_json = nix_fleet
                .get(*node)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("fleet.{arch}.{node}: missing string"))?;

            if rust_json != nix_json {
                return Err(parity_diff(
                    &format!("fleet-acme/{node}.nix"),
                    arch,
                    &rust_json,
                    nix_json,
                ));
            }

            println!("  [FLEET GREEN]  fleet-acme/{node}.nix ({arch}) -> evalR9Fleet matches");
            report.fleet_nodes += 1;
        }
    }

    for arch in ARCHES {
        let arch_cases = fleet_negative
            .get(*arch)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("fleetNegative.{arch}: missing object"))?;

        for (case, expected_code) in FLEET_NEGATIVE_CASES {
            let entry = arch_cases
                .get(*case)
                .and_then(Value::as_object)
                .ok_or_else(|| format!("fleetNegative.{arch}.{case}: missing object"))?;
            if entry.get("ok").and_then(Value::as_bool) != Some(false) {
                return Err(format!(
                    "[FLEET FALSE PASS] {case} ({arch}) unexpectedly passed; expected [{expected_code}]"
                ));
            }

            let tag = format!("[{expected_code}]");
            let errors = entry
                .get("errors")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("fleetNegative.{arch}.{case}.errors: missing list"))?;
            if !errors.iter().filter_map(Value::as_str).any(|error| error.starts_with(&tag)) {
                return Err(format!(
                    "[FLEET CODE MISMATCH] {case} ({arch}): expected {tag}, got {errors:?}"
                ));
            }

            println!("  [FLEET TRAP]   {case} ({arch}) -> rejected with {tag}");
            report.fleet_negative += 1;
        }
    }

    Ok(report)
}

pub fn check_pkg_catalog_parity() -> Result<(), String> {
    let _guard = lock_nix_gate();
    let root = repo_root();
    let path = root.join("nix/pkgs/r9pkgs.nix");
    let expr = format!("(import {}).catalog", path.display());
    let nix = nix_eval_expr(&root, &expr)?;

    let mut rust_map = serde_json::Map::new();
    for record in r9_nixcfg::pkgs::CATALOG {
        rust_map.insert(
            record.name.to_owned(),
            serde_json::json!({
                "name": record.name,
                "binary_crate": record.binary_crate,
                "allowed_layers": record.allowed_layers,
                "bins": record.bins,
                "sysroot_files": record.sysroot_files,
            }),
        );
    }
    let rust = Value::Object(rust_map);
    if rust != nix {
        return Err(format!("r9pkgs catalog drift:\n  r9-nixcfg: {rust}\n  nix/import: {nix}"));
    }
    Ok(())
}

pub fn run_flake_check() -> Result<(), String> {
    let _guard = lock_nix_gate();
    let root = repo_root();
    nix_flake_check(&root.join("gates/nixcfg"), &root)
}

/// Exact key, count and code equality between the Nix and Rust registries.
pub fn check_registry_parity() -> Result<(), String> {
    let _guard = lock_nix_gate();
    let root = repo_root();
    let expr = format!(
        "(import {} {{ fleetLib = null; }}).registry",
        root.join("gates/nixcfg/parity-fixtures.nix").display()
    );
    let registry = nix_eval_expr(&root, &expr)?;

    let names = |key: &str| -> Result<Vec<String>, String> {
        registry
            .get(key)
            .and_then(Value::as_array)
            .ok_or_else(|| format!("registry.{key}: missing list"))?
            .iter()
            .map(|v| {
                v.as_str().map(str::to_owned).ok_or_else(|| format!("registry.{key}: non-string"))
            })
            .collect()
    };
    let positive = names("positive")?;
    let isolated = names("isolated")?;
    let negative = registry
        .get("negative")
        .and_then(Value::as_object)
        .ok_or_else(|| "registry.negative: missing object".to_owned())?;

    exact_list("positive", &positive, POSITIVE_FIXTURES)?;
    exact_list("isolated", &isolated, ISOLATED_FIXTURES)?;
    exact_keys(
        "negative",
        negative.keys().map(String::as_str),
        NEGATIVE_FIXTURES.iter().map(|(name, _)| *name),
    )?;
    for (name, code) in NEGATIVE_FIXTURES {
        let nix_code = negative.get(*name).and_then(Value::as_str);
        if nix_code != Some(*code) {
            return Err(format!("registry code drift on {name}: rust={code} nix={nix_code:?}"));
        }
    }
    Ok(())
}

/// Wrong-type and unknown-key inputs must fail natively on both sides, never
/// as a coded `[E_*]` invariant.
pub fn run_isolated_gate() -> Result<usize, String> {
    let _guard = lock_nix_gate();
    let root = repo_root();
    let fixtures_dir = root.join("gates/nixcfg/fixtures");
    let isolated = nix_eval(&root, ".isolated")?;
    let loader = StdFsLoader;
    let mut failures = Vec::new();
    let mut checked = 0;

    for arch in ARCHES {
        let results = isolated
            .get(*arch)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("isolated.{arch}: missing object"))?;
        exact_keys(
            &format!("isolated.{arch}"),
            results.keys().map(String::as_str),
            ISOLATED_FIXTURES.iter().copied(),
        )?;

        for name in ISOLATED_FIXTURES {
            let entry = &results[*name];
            if entry.get("success").and_then(Value::as_bool) != Some(false) {
                failures.push(format!("[NIX FALSE PASS] {name} ({arch})"));
            }
            match entry.get("codes") {
                Some(Value::Null) => {}
                Some(Value::Array(codes)) if codes.is_empty() => {}
                other => failures.push(format!("[NIX CODED] {name} ({arch}): {other:?}")),
            }

            let fixture = fixtures_dir.join(name);
            let fixture_str = fixture
                .to_str()
                .ok_or_else(|| format!("fixture path is not UTF-8: {}", fixture.display()))?;
            match evaluate_node_config(&loader, fixture_str, arch) {
                Ok(_) => failures.push(format!("[RUST FALSE PASS] {name} ({arch})")),
                Err(error) if error.schema_code().is_some() => {
                    failures.push(format!("[RUST CODED] {name} ({arch}): {error}"));
                }
                Err(_) => {}
            }
            checked += 1;
        }
    }

    if failures.is_empty() { Ok(checked) } else { Err(failures.join("\n")) }
}

fn exact_list(what: &str, nix: &[String], rust: &[&str]) -> Result<(), String> {
    if nix.len() != rust.len() {
        return Err(format!(
            "registry {what}: nix has {} entries, rust has {}",
            nix.len(),
            rust.len()
        ));
    }
    exact_keys(what, nix.iter().map(String::as_str), rust.iter().copied())
}

fn exact_keys<'a>(
    what: &str,
    nix: impl Iterator<Item = &'a str>,
    rust: impl Iterator<Item = &'a str>,
) -> Result<(), String> {
    let nix: Vec<&str> = nix.collect();
    let rust: Vec<&str> = rust.collect();
    let nix_set: BTreeSet<&str> = nix.iter().copied().collect();
    let rust_set: BTreeSet<&str> = rust.iter().copied().collect();
    if nix.len() != nix_set.len() || rust.len() != rust_set.len() {
        return Err(format!("{what}: duplicate registry entries"));
    }
    if nix_set != rust_set {
        let only_nix: Vec<_> = nix_set.difference(&rust_set).collect();
        let only_rust: Vec<_> = rust_set.difference(&nix_set).collect();
        return Err(format!("{what}: only nix {only_nix:?}, only rust {only_rust:?}"));
    }
    Ok(())
}

pub fn check_fixture_corpus() -> Result<(), String> {
    let fixtures_dir = repo_root().join("gates/nixcfg/fixtures");

    for name in POSITIVE_FIXTURES {
        let path = fixtures_dir.join(name);
        if !path.is_file() {
            return Err(format!("listed positive fixture is missing: {name}"));
        }
    }
    for (name, _) in NEGATIVE_FIXTURES {
        let path = fixtures_dir.join(name);
        if !path.is_file() {
            return Err(format!("listed negative fixture is missing: {name}"));
        }
    }
    for node in FLEET_NODES {
        let path = fixtures_dir.join(format!("fleet-acme/{node}.nix"));
        if !path.is_file() {
            return Err(format!("listed fleet node fixture is missing: fleet-acme/{node}.nix"));
        }
    }

    for name in ISOLATED_FIXTURES {
        if !fixtures_dir.join(name).is_file() {
            return Err(format!("listed isolated fixture is missing: {name}"));
        }
    }
    for name in scan_fixtures(&fixtures_dir.join("isolated"), "")? {
        let listed = format!("isolated/{name}");
        if !ISOLATED_FIXTURES.contains(&listed.as_str()) {
            return Err(format!("unlisted isolated fixture: {listed}"));
        }
    }

    let root_positive: BTreeSet<String> = scan_fixtures(&fixtures_dir, "valid-")?;
    let root_negative: BTreeSet<String> = scan_fixtures(&fixtures_dir, "invalid-")?;

    for name in &root_positive {
        if !POSITIVE_FIXTURES.contains(&name.as_str()) {
            return Err(format!("unlisted positive fixture: {name}"));
        }
    }
    for name in &root_negative {
        if !NEGATIVE_FIXTURES.iter().any(|(listed, _)| listed == name) {
            return Err(format!("unlisted negative fixture: {name}"));
        }
    }

    Ok(())
}

fn scan_fixtures(dir: &Path, prefix: &str) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    let entries =
        fs::read_dir(dir).map_err(|error| format!("failed to read {}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("failed to read fixture entry: {error}"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(prefix) && name.ends_with(".nix") {
            names.insert(name);
        }
    }
    Ok(names)
}

fn nix_eval(root: &Path, select: &str) -> Result<Value, String> {
    let eval_file = root.join("gates/nixcfg/eval-parity.nix");
    let expr =
        format!("(import {} {{ repoRoot = {}; }}){select}", eval_file.display(), root.display());
    nix_eval_expr(root, &expr)
}

fn nix_eval_expr(root: &Path, expr: &str) -> Result<Value, String> {
    let output = Command::new("nix")
        .args([
            "eval",
            "--json",
            "--offline",
            "--impure",
            "--extra-experimental-features",
            "nix-command flakes",
            "--expr",
            expr,
        ])
        .current_dir(root)
        .output()
        .map_err(|error| format!("failed to spawn `nix eval`: {error}"))?;

    if !output.status.success() {
        return Err(format!(
            "`nix eval --expr` failed:\n{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    serde_json::from_slice(&output.stdout).map_err(|error| {
        format!(
            "`nix eval --expr` returned invalid JSON: {error}\n{}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn nix_flake_check(flake_dir: &Path, root: &Path) -> Result<(), String> {
    let flake_ref = format!("path:{}", flake_dir.display());
    let output = Command::new("nix")
        .args([
            "flake",
            "check",
            "--no-build",
            "--offline",
            "--impure",
            "--extra-experimental-features",
            "nix-command flakes",
            &flake_ref,
        ])
        .env("R9_NIXCFG_REPO_ROOT", root)
        .current_dir(flake_dir)
        .output()
        .map_err(|error| format!("failed to spawn `nix flake check`: {error}"))?;

    if !output.status.success() {
        return Err(format!(
            "`nix flake check --no-build` failed:\n{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    Ok(())
}

fn parity_diff(name: &str, arch: &str, rust_json: &str, nix_json: &str) -> String {
    let mut message = format!(
        "PARITY DRIFT on {name} (arch={arch}):\n  r9-nixcfg : {rust_json}\n  nix eval  : {nix_json}\n"
    );

    match (serde_json::from_str::<Value>(rust_json), serde_json::from_str::<Value>(nix_json)) {
        (Ok(rust), Ok(nix)) => {
            let mut diffs = Vec::new();
            diff_value("", &rust, &nix, &mut diffs);
            if diffs.is_empty() {
                message.push_str("  (parsed values are equal; byte-level difference remains)\n");
            } else {
                message.push_str("  key-path diff:\n");
                for diff in diffs.iter().take(40) {
                    message.push_str("    ");
                    message.push_str(diff);
                    message.push('\n');
                }
                if diffs.len() > 40 {
                    message.push_str(&format!("    ... {} more differences\n", diffs.len() - 40));
                }
            }
        }
        _ => message.push_str("  (at least one side is not valid JSON)\n"),
    }

    message
}

fn diff_value(path: &str, rust: &Value, nix: &Value, diffs: &mut Vec<String>) {
    match (rust, nix) {
        (Value::Object(rust_map), Value::Object(nix_map)) => {
            let keys: BTreeSet<&String> = rust_map.keys().chain(nix_map.keys()).collect();
            for key in keys {
                let child = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
                match (rust_map.get(key), nix_map.get(key)) {
                    (Some(rust_value), Some(nix_value)) => {
                        diff_value(&child, rust_value, nix_value, diffs);
                    }
                    (Some(rust_value), None) => {
                        diffs.push(format!("{child}: only r9-nixcfg has {rust_value}"));
                    }
                    (None, Some(nix_value)) => {
                        diffs.push(format!("{child}: only nix eval has {nix_value}"));
                    }
                    (None, None) => {}
                }
            }
        }
        (Value::Array(rust_items), Value::Array(nix_items)) => {
            for index in 0..rust_items.len().max(nix_items.len()) {
                let child = format!("{path}[{index}]");
                match (rust_items.get(index), nix_items.get(index)) {
                    (Some(rust_value), Some(nix_value)) => {
                        diff_value(&child, rust_value, nix_value, diffs);
                    }
                    (Some(rust_value), None) => {
                        diffs.push(format!("{child}: only r9-nixcfg has {rust_value}"));
                    }
                    (None, Some(nix_value)) => {
                        diffs.push(format!("{child}: only nix eval has {nix_value}"));
                    }
                    (None, None) => {}
                }
            }
        }
        _ => {
            if rust != nix {
                diffs.push(format!("{path}: r9-nixcfg={rust} nix={nix}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_path_diff_reports_nested_objects_and_arrays() {
        let rust = serde_json::json!({
            "authority": { "activeSigningKid": 2 },
            "kernelParams": [ "console=0", "baud=115200" ],
        });
        let nix = serde_json::json!({
            "authority": { "activeSigningKid": 1 },
            "kernelParams": [ "console=0", "baud=9600" ],
        });

        let mut diffs = Vec::new();
        diff_value("", &rust, &nix, &mut diffs);

        assert!(diffs.iter().any(|diff| diff.starts_with("authority.activeSigningKid:")));
        assert!(diffs.iter().any(|diff| diff.starts_with("kernelParams[1]:")));
    }
}
