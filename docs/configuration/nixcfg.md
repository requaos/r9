# Nix configuration with `r9-nixcfg`

> **Status:** Current implementation; host parity and generated-option verification noted below.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** The bounded, pure Rust evaluator used by `inst` and `r9-rebuild`. This is not a general Nix, Nixpkgs, or NixOS implementation.

`r9-nixcfg` evaluates a node module and its static imports, applies the r9 option defaults, validates the result, and produces a typed `NodeSpec`. `r9-rebuild` consumes that specification to compile generations. The evaluator performs no network access, derivation building, or shell execution.

The usual entry point is `/cfg/r9/configuration.nix`:

```nix
{ config, lib, ... }:
{
  imports = [ ./hardware.nix ];

  networking = {
    sysname = "desk01";
    domain = lib.mkDefault "acme.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  system.stateVersion = "2026.12";
}
```

Use `r9-rebuild check --config /cfg/r9/configuration.nix` to evaluate, validate, compile the in-memory unit list, and check the unit argument limits without staging a generation.

## Supported Nix subset

“Total” describes the evaluator's termination and error behavior, not completeness of the Nix language. Evaluation is deterministic and bounded by 128 recursion levels and 16,384 evaluation steps. Syntax and schema failures carry source spans where available; import cycles, value cycles, and budget exhaustion are errors rather than nontermination.

| Area | Supported behavior |
| --- | --- |
| Module roots | A module function such as `{ config, lib, ... }: { ... }`, or a plain attribute-set expression. Root parameters can use the supplied `config`, `lib`, `builtins`, `arch`, `nodes`, `domProfiles`, `pkgs`, and `toString` values. `nodes` and `domProfiles` are empty in this evaluator; `pkgs` exposes the r9pkgs name catalog. |
| Imports | Static `imports` lists containing paths or strings. Relative paths resolve against the importing file. Absolute, `/n/dom/...`, and `venti://...` paths are supported through the source loader. Imports load depth-first, imported modules precede importers, duplicates are removed by path and content digest, and cycles are rejected. |
| Values | `null`, booleans, signed integers, strings, paths, lists, attribute sets, and `rec` attribute sets. URI literals become strings. String interpolation accepts strings and paths. |
| Bindings | Dotted attribute paths, static or evaluated attribute names in ordinary attribute sets, `inherit`, and `inherit (from)`. `let ... in` and `rec` support forward references through dependency-ordered, acyclic binding resolution. Dynamic names in `let`/`rec` bindings are rejected. |
| Expressions | Parentheses, `if`/`then`/`else`, `with`, `assert`, attribute selection with optional `or` defaults, `?` attribute tests, and application of the supported built-ins. Only the module root may be a lambda; nested or higher-order user lambdas are outside the subset. |
| Operators | `!` and integer negation; short-circuit `&&`, `||`, and `->`; `==`, `!=`; list concatenation `++`; attribute update `//`; integer `+`, `-`, `*`, `/`, `<`, `<=`, `>`, `>=`; and string/path forms of `+`. Arithmetic overflow and division by zero are errors. |
| `lib` | `mkIf`, `mkMerge`, `mkOverride`, `mkDefault`, `mkForce`, `optional`, `optionals`, and `toString`. |
| `builtins` | `toString`, `elem`, `length`, `attrNames`, `true`, `false`, and `null`. |

The following are deliberately unsupported: floating-point literals, legacy `let { ... }`, nested lambdas, interpolated paths, Nix search paths such as `<nixpkgs>`, arbitrary built-ins, derivations, fetching, and environment or process access. In particular, `builtins.derivation`, `fetchurl`, `fetchTarball`, `fetchGit`, `fetchTree`, `exec`, `getEnv`, and `getFlake` fail as impure operations. A `venti://` import is translated to the already-mounted `/n/venti/<score>` path; the evaluator never fetches it.

Implementation: [`eval.rs`](../../sys/src/lib/r9-nixcfg/src/eval.rs), [`merge.rs`](../../sys/src/lib/r9-nixcfg/src/merge.rs), and [`imports.rs`](../../sys/src/lib/r9-nixcfg/src/imports.rs).

## Demand-driven fixpoint and merge combinators

`ModuleFixpoint` does not eagerly evaluate a single global `config` attrset. Attribute values are thunks, and a read of `config.some.path` resolves only that path, its dependencies, and any required schema default. Resolved paths are memoized. A `visiting` path stack detects cycles such as `a -> b -> a`, while the shared evaluation budget bounds the work.

When no definition supplies a path, `OPTION_ROOT` supplies its declared default or reports an unset required option. After the complete merged tree is materialized, `NodeSpec::from_evaluated_nix` applies types and cross-option invariants.

Definitions use the NixOS-style priority lattice: **a lower number wins**.

| Form | Priority | Merge behavior |
| --- | ---: | --- |
| `lib.mkForce value` | 50 | Overrides normal and default definitions at the same leaf. |
| Ordinary assignment | 100 | Normal priority. |
| `lib.mkDefault value` | 1000 | Used only when no stronger definition wins. |
| `lib.mkOverride n value` | `n` | Selects an explicit signed 32-bit priority. |

At the winning priority, lists concatenate in deterministic module order, attrset-valued leaves merge recursively, and scalar values must be deeply equal. Different scalar winners at the same priority are a `PriorityConflict`, not an arbitrary last-definition win.

- `lib.mkIf condition body` contributes `body` only when `condition` is true. As in the host module semantics, closed `services.desktop` groups are still checked for unknown keys in a false `mkIf` body.
- `lib.mkMerge [ a b ... ]` splices several definitions into the surrounding merge; it is not list concatenation by itself.
- Literal `{ _type = "if"; ... }`, `{ _type = "merge"; ... }`, and `{ _type = "override"; ... }` attrsets are recognized as well as the native `lib` calls, allowing shared module helpers to use the same representation.

For example, this fragment enables a desktop by default, forces the SMP value, and adds a kernel parameter only when the merged desktop setting is enabled:

```nix
{ config, lib, ... }:
{
  services.desktop.enable = lib.mkDefault true;
  boot.debug.smp = lib.mkForce 4;
  boot.kernelParams = lib.mkMerge [
    (lib.mkIf config.services.desktop.enable [ "console=fb" ])
    [ "debug=net" ]
  ];
}
```

Implementation: [`value.rs`](../../sys/src/lib/r9-nixcfg/src/value.rs) and [`merge.rs`](../../sys/src/lib/r9-nixcfg/src/merge.rs).

## `NodeSpec`, canonical JSON, and generation identity

Evaluation returns an `EvaluatedGeneration` with four distinct products:

1. `spec`: the typed `NodeSpec`, including architecture, hardware, boot, networking, mesh, security, services, programs, users, package selections, and activation policy. `system.stateVersion`, `networking.sysname`, and `networking.domain` are required. Architecture aliases normalize to `x86_64`, `aarch64`, or `riscv64` in the typed specification.
2. `raw_merged`: the fully merged Nix value after defaults, retained for consumers that need raw structured values such as RBAC policy data.
3. `generation_blake3`: BLAKE3 of the compact canonical JSON produced by `NodeSpec::to_canonical_json()`.
4. `frozen_nix`: a self-contained `evaluated.nix` with imports resolved inline and the digest recorded in its header.

Canonical JSON object keys are lexicographically sorted, strings are escaped deterministically, and there is no insignificant whitespace. It matches the host module's `builtins.toJSON config.system.build.normalizedSpec` contract. Consequently, formatting and file layout alone do not change generation identity. List ordering remains semantic and is not sorted away.

The digest identifies the validated specification, not the comments or formatting of the source files. The frozen Nix artifact preserves the evaluated input for offline boot and later activation.

Implementation: [`lib.rs`](../../sys/src/lib/r9-nixcfg/src/lib.rs) and [`schema/mod.rs`](../../sys/src/lib/r9-nixcfg/src/schema/mod.rs).

## Six-module schema organization

The host Nix declarations and Rust schema are split into matching domain modules. `r9-node-options.nix` and `schema/mod.rs` additionally own the root `system` tree, service registry, shared defaults, typed projection, and canonical JSON.

| Domain module | Host Nix declaration | Rust schema |
| --- | --- | --- |
| Boot and storage | [`nix/modules/r9/boot-storage.nix`](../../nix/modules/r9/boot-storage.nix) | [`schema/boot_storage.rs`](../../sys/src/lib/r9-nixcfg/src/schema/boot_storage.rs) |
| Networking, time, and environment | [`nix/modules/r9/network-time.nix`](../../nix/modules/r9/network-time.nix) | [`schema/network_time.rs`](../../sys/src/lib/r9-nixcfg/src/schema/network_time.rs) |
| Security and mesh | [`nix/modules/r9/security-mesh.nix`](../../nix/modules/r9/security-mesh.nix) | [`schema/security_mesh.rs`](../../sys/src/lib/r9-nixcfg/src/schema/security_mesh.rs) |
| Desktop and applications | [`nix/modules/r9/desktop-apps.nix`](../../nix/modules/r9/desktop-apps.nix) | [`schema/desktop_apps.rs`](../../sys/src/lib/r9-nixcfg/src/schema/desktop_apps.rs) |
| Programs and users | [`nix/modules/r9/programs-users.nix`](../../nix/modules/r9/programs-users.nix) | [`schema/programs_users.rs`](../../sys/src/lib/r9-nixcfg/src/schema/programs_users.rs) |
| Hardware | [`nix/modules/r9/hardware.nix`](../../nix/modules/r9/hardware.nix) | [`schema/hardware.rs`](../../sys/src/lib/r9-nixcfg/src/schema/hardware.rs) |

The package catalog has a parallel mirror in [`nix/pkgs/r9pkgs.nix`](../../nix/pkgs/r9pkgs.nix) and [`pkgs.rs`](../../sys/src/lib/r9-nixcfg/src/pkgs.rs).

## Emission and lossless CST editing

The crate has separate whole-file and surgical-edit paths:

- `emit_configuration_nix(&NodeSpec)` renders a clean, human-readable `configuration.nix` for a new installation. It is intentionally a fresh emitter, not a comment-preserving round trip.
- `emit_frozen_evaluated_nix(...)` renders the self-contained generation artifact described above.
- `patch_nix_attr_lossless(source, path, value)` uses the retained `rnix`/Rowan CST to replace one existing dotted or nested value, or insert a missing binding into the deepest existing parent attrset. Only the target token range or insertion point changes; unrelated comments, blank lines, imports, `let` bindings, and formatting remain byte-for-byte intact.

The patcher rejects an empty path, an ambiguous structural target, a non-attrset intermediate, and a module body it cannot safely locate. It reparses the result before returning it. It does not evaluate arbitrary Nix to decide where an edit belongs.

Implementation: [`emit.rs`](../../sys/src/lib/r9-nixcfg/src/emit.rs).

## Nix/Rust parity and the generated option reference

The host side uses Nixpkgs `lib.evalModules`; the guest and host tooling use the Rust evaluator. The parity runner compares declared options, normalized JSON, and first validation failures over registered positive, negative, isolated, and fleet fixtures. Mechanical option tests also check that every Rust `OPTION_ROOT` leaf is declared in Nix and projected into `normalizedSpec`.

- Parity implementation: [`tools/nixcfg-parity`](../../tools/nixcfg-parity/).
- Fixtures: [`gates/nixcfg/fixtures`](../../gates/nixcfg/fixtures/).
- Option audit and freshness tests: [`tests/options.rs`](../../sys/src/lib/r9-nixcfg/tests/options.rs).
- Complete option table: [generated r9 Nix option reference](../r9-nix-options-reference.md).

**`riscv64` correction verified:** `OPTION_ROOT` now includes `riscv64` in `system.arch`, `DefaultRule::Arch` renders all three canonical architectures, and a regression test checks the complete enum. The generated reference has been regenerated with the same values. The `r9-nixcfg` options tests passed **7/7**, and the `nixcfg-parity` options tests passed **5/5**. These are host-side checks, not QEMU or physical-hardware evidence.

For future schema changes, update the declarations and regenerate the reference with `R9_UPDATE_OPTION_DOCS=1` through `option_reference_matches_generated_markdown`; never hand-patch the generated table.
