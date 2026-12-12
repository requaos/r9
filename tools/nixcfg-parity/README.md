# `nixcfg-parity`

Standalone `#![forbid(unsafe_code)]` differential test runner for
`PLAN-NIXCFG-05`.

It evaluates every fixture through:

1. `r9_nixcfg::evaluate_node_config` / `NodeSpec::to_canonical_json`.
2. `nix eval --json --impure --expr` over `gates/nixcfg/eval-parity.nix`
   (`lib.evalModules`).

Positive fixtures must produce identical canonical JSON. Negative fixtures must
be refused with the same `[E_*]` code. A structured key-path diff is printed on
any positive mismatch.

```sh
nix develop --command cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
nix develop --command cargo clippy --manifest-path tools/nixcfg-parity/Cargo.toml --all-targets
```

The runner sets `R9_NIXCFG_REPO_ROOT` and uses `nix --offline --impure`; no
network access is performed by the parity gate. `cargo test` also runs
`nix flake check --no-build` as a separate parallel test.
