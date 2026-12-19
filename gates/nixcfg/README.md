# `gates/nixcfg` — host-module / `r9-nixcfg` parity gate

This directory is self-contained and does not modify the root `flake.nix` or
`xtask/`.

## What it checks

`nix/modules/r9-node-options.nix` mirrors the option tree, defaults, dynamic
defaults, and `[E_*]` invariants in `sys/src/lib/r9-nixcfg/`.
`gates/nixcfg/parity-fixtures.nix` evaluates every fixture through both paths:

* `r9_nixcfg::evaluate_node_config` in-process, then `NodeSpec::to_canonical_json`.
* `nixpkgs.lib.evalModules` through `nix/lib/eval-r9-fleet.nix`, then
  `builtins.toJSON config.system.build.normalizedSpec`.

Positive fixtures must match byte-for-byte. Negative fixtures must be rejected
with the same `[E_*]` code.

## Fixture matrix

| Fixture | Role / assertion |
| :--- | :--- |
| `valid-terminal-min.nix` | Minimal standalone graphical terminal |
| `valid-fossil01.nix` | Fossil storage server joining `da01` |
| `valid-venti01.nix` | Venti CAS node joining `da01` |
| `valid-cpu01.nix` | Headless CPU compute worker joining `da01` |
| `valid-1a-seed-da.nix` | `da01.acme.r9` company-seed authority |
| `valid-1b-standalone.nix` | `desk.glenda.r9` full standalone stack |
| `valid-2-join-gpu.nix` | `gpu04` join node with profile + `mkIf`/`mkDefault` |
| `valid-dmz-enroll.nix` | Attenuated `enroll01` DMZ subordinate authority |
| `fleet-acme/` | Five-node `acme.r9` fleet with shared domain defaults |
| `invalid-dmz-leak.nix` | `E_DMZ_PRIVILEGE_LEAK` |
| `invalid-inline-psk.nix` | `E_INLINE_SECRET_FORBIDDEN` |
| `invalid-venti-missing.nix` | `E_FOSSIL_MISSING_LOCAL_VENTI` |
| `invalid-sysname.nix` | `E_INVALID_SYSNAME` |
| `invalid-topology-conflict.nix` | `E_TOPOLOGY_CONFLICT` |
| `invalid-topology-unset.nix` | `E_TOPOLOGY_UNSET` |
| `invalid-ed25519-pub.nix` | `E_INVALID_ED25519_PUB_HEX` |
| `invalid-token-file.nix` | `E_MISSING_TOKEN_FILE` |
| `invalid-venti-partitions.nix` | `E_VENTI_MISSING_PARTITIONS` |
| `invalid-fossil-partition.nix` | `E_FOSSIL_MISSING_PARTITION` |
| `invalid-dmz-mode.nix` | `E_DMZ_REQUIRES_SUBORDINATE_MODE` |
| `invalid-argv-limit.nix` | `E_ARGV_LIMIT_128B` |
| `valid-launch-base-hooks.nix` | The launch base's activation: every hook option set (LB-1) |
| `invalid-hook-name.nix` | `E_HOOK_NAME` |
| `invalid-hook-reference.nix` | `E_HOOK_REFERENCE` |

### Desktop customization (`services.desktop`, design §2)

`valid-desktop-*.nix` cover defaults, a disabled-but-customized desktop, each
preset, all 29 colour roles, every fit spelling, min/max bounds (including
`linesPerStep = 9223372036854775807` and `"page"`), 1024-byte UTF-8 paths, a
Plan 9 font, every binding alias, all 112 triggers, and list merging with
`mkDefault`/`mkForce`/`mkIf` (`profiles/desktop-common.nix`), and
`input.scroll.wheel.enable = false` (`valid-desktop-wheel-off.nix`, the
2026-12-17 contract amendment).
`invalid-desktop-*.nix` carry at least one fixture per `E_DESKTOP_*` code,
boundary values, and `invalid-desktop-first-*.nix` first-failure-order cases.
Desktop checks are chained: only the first failing one is false, in the
order of `CONTRACT.md` in `sys/src/lib/r9-desktop-config`. The count check
(`> 112`) is unreachable because only 112 distinct triggers exist, so
`invalid-desktop-binding-113.nix` reports `E_DESKTOP_BINDING_CONFLICT`.

`fixtures/isolated/` holds wrong-type and unknown-key inputs. They are not in
the coded negative registry: both evaluators must reject them natively, with
no `[E_*]` code (`isolated` in `parity-fixtures.nix`, `ISOLATED_FIXTURES` in
`tools/nixcfg-parity`). The Rust runner also checks that the Nix and Rust
registries have exactly the same keys, counts and codes.

Only invariants implemented by `r9-nixcfg` are in the negative corpus. Port and
CIDR syntax are not validated by `r9-nixcfg`, so they are not host-only
assertions here. The draft `E_DISK_ALIGNMENT_8K` assertion is likewise omitted:
`r9-nixcfg` does not validate disk geometry, and a host-only assertion would
break parity.

Rust's type-level codes (`E_INVALID_ARCH`, `E_INVALID_AUTH_MODE`,
`E_INVALID_ENROLL_METHOD`, `E_INVALID_UNLOCK_POLICY`, `E_GROUP_BIT_RANGE`,
`E_INVALID_COMPRESSION`) are enforced by the matching Nix option types and
surface as `evalModules` type errors rather than `[E_*]` throws.

## Run

```sh
# Rust <-> Nix bit-exact gate (also runs the Nix flake check)
nix develop --command cargo test --manifest-path tools/nixcfg-parity/Cargo.toml

# JSON matrix + fleet diagnostics used by the Rust runner
REPO=$(git rev-parse --show-toplevel)
nix --offline eval --impure --json --expr \
  "import $REPO/gates/nixcfg/eval-parity.nix { repoRoot = $REPO; }"

# Standalone Nix schema + negative traps + fleet diagnostics
cd gates/nixcfg
R9_NIXCFG_REPO_ROOT=$(git rev-parse --show-toplevel) \
  nix flake check --no-build --impure --offline
```

`--impure` is only needed because this flake lives in a subdirectory and reaches
`../../nix`; `--offline` guarantees zero network access. `flake.lock` pins the
same nixpkgs revision as the root lock at the time of writing; refresh it with
`nix flake lock` when the root pin moves.

## Wiring into the root flake (after `06-13`)

Once the active root `flake.nix` work lands, add:

```nix
r9FleetLib = import ./nix/lib/eval-r9-fleet.nix { inherit (nixpkgs) lib; };
checks.${system}.r9-nixcfg-module-schema =
  import ./gates/nixcfg/check.nix { pkgs = nixpkgs.legacyPackages.${system}; fleetLib = r9FleetLib; };
```

`check.nix` evaluates the x86_64 and aarch64 matrices, the positive fleet,
all node/fleet negative traps, and emits both fleet JSON manifests.
