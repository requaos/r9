# Cross-check tests

`cross_check.sh` is the end-to-end gate for the harness.  It builds
`r9-elfcheck`, optionally builds the real artifacts, and runs the checker
with `--deny-warnings` over:

* `target/std/x86_64/rhello.elf`
* `target/std/aarch64/rhello.elf`
* every `*.elf` under `vendor/apex/build/` (when present)

The rhello ELFs are the ones `cargo xtask std --arch <arch> --program
rhello` produces.  The APEX ELFs are the ones `nix develop ./vendor/apex
-c make -C vendor/apex check` produces.

## Usage

From the repo root, in the root devshell:

```sh
# use artifacts already built
sh tools/r9-toolchain/tests/cross_check.sh

# build both architectures and the APEX smoke set first
sh tools/r9-toolchain/tests/cross_check.sh --build-rhello --build-apex --require-apex
```

`R9_ELFCHECK` overrides the checker binary.  `CARGO_TARGET_DIR` is
honoured when locating the default build.

## Why zero warnings matters

`SYMS-ABSENT` is a warning because the APEX/classic-APE mixing audit
cannot read a stripped image.  r9 ships its user binaries with symbols,
so a real rhello or APEX ELF must have no warning at all.  The
`--deny-warnings` flag is what turns that expectation into the gate.
