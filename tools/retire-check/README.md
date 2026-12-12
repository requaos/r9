# `tools/retire-check` — Phase 16 Harvey retirement scoreboard

The mechanical checklist for `RETIRE-01` through `RETIRE-05` in
`.planning/REQUIREMENTS.md`.  It is a standalone host workspace: no
dependency on the kernel workspace, no dependency crates, and no writes to
the tree it scans.

```sh
cargo run --manifest-path tools/retire-check/Cargo.toml -- --root .
cargo run --manifest-path tools/retire-check/Cargo.toml -- --root . --strict
cargo run --manifest-path tools/retire-check/Cargo.toml -- --root . --check retire-01
cargo run --manifest-path tools/retire-check/Cargo.toml -- --root . --json
```

Report mode (the default) always exits 0.  `--strict` exits 1 when any of
`RETIRE-01`..`RETIRE-05` is OPEN.  `--check` scopes the exit status to one
or more named gates and is repeatable.

## The five auditors

| Requirement | Source (`src/`) | What it proves |
|---|---|---|
| `RETIRE-01` | `devtab.rs` | Every `#` device in `port/src/namec.rs`'s `registry_attach` resolves to a module declared in `port/src/lib.rs`, carries `#[forbid(unsafe_code)]` or `#![forbid(unsafe_code)]`, and has no `unsafe` outside the four documented floor modules (`globalalloc`, `mcslock`, `devip_waker`, `framestore`).  The `#A`/`#V`/`#P` cores are included before their `namec` arms land. |
| `RETIRE-02` | `manifests.rs` | Every staged `[[file]]`/`[[tree]]` binary and every tier-0 `[[library]]` audit row in `xtask/manifests/{amd64,arm64}/*.toml` is classified `R9_NATIVE`, `CARRIED_BOOTSTRAP`, or `HARVEY_REMAINING`.  The gate opens on any staged `HARVEY_REMAINING` entry and names the manifest and Harvey source. |
| `RETIRE-03` | `toolchain.rs` | `vendor/apex/` (source shape and build recipes), `tools/r9-toolchain/` (target specs), `vendor/harvey/` absent, and the six carried bootstrap compilers (`6c`, `6a`, `6l`, `7c`, `7a`, `7l`) staged. |
| `RETIRE-04` | `gates.rs` | `flake.nix`, `nix/gates/*.sh` and `xtask/src/**/*.rs` contain no `R9_HARVEY_DIR`, `HARVEY_SRC`, `inputs.harvey` or `R9_MKPAQFS`; each gate script is reported Harvey-free or still pulling Harvey. |
| `RETIRE-05` | `toolchain.rs` | `vendor/harvey/` is gone, the README carries a retirement banner, and the archive/read-only record is present. |

## Classification rules

`RETIRE-02` is deliberately explicit:

* `CARRIED_BOOTSTRAP`: basenames `6c`, `6a`, `6l`, `7c`, `7a`, `7l`
  (including the `h`-prefixed staged names), classic APE archives
  (`libap.a`, `libape.a`) and any path carrying an `ape`/`apex` component.
* `R9_NATIVE`: `source = "rust"` / `"generated"` / `"workspace"`, or a
  Harvey entry rewritten to an r9 artifact.
* `HARVEY_REMAINING`: every other staged Harvey executable, archive or
  probe.

Text members (rc scripts, fonts, configs, C/asm fixtures) are not counted as
binaries.  `[[library]]` rows with `in_image = false` are classified but are
not staged, so they do not open `RETIRE-02`; the live count is reported as
`library_audit_rows` / `library_audit_harvey`.

## Tests

```sh
cargo test --manifest-path tools/retire-check/Cargo.toml
cargo clippy --manifest-path tools/retire-check/Cargo.toml --all-targets
```

`tests/fixtures.rs` is RED → GREEN over synthetic repositories:
`RETIRE-01` fails when a real device drops the forbid or adds an `unsafe`
block and passes on a clean tree (including the `devip_waker` floor);
`RETIRE-02` passes with native + `6*`/`7*`/APE members and fails loudly on a
staged Harvey `cat` or `ramfs`; `RETIRE-04` catches `inputs.harvey` and
`R9_HARVEY_DIR` and passes once removed.  `tests/live_tree.rs` runs against
the real checkout, asserts `RETIRE-01` PASSES on `main`, and prints the live
counts for `RETIRE-02`..`RETIRE-05`.
