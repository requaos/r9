# Desktop milestone: pre-milestone verification baseline

- Taken: 2026-12-15, branch `feat/declarative-desktop` at `603c25e1`, main checkout, host aarch64-darwin.
- Toolchain: nix devshell rust 1.95.0-nightly-2026-01-30. Network was available (no `--offline` needed).
- `cargo test` runs used the default (fail-fast) mode, except for the two failing crates, which were rerun with `--no-fail-fast` to get full counts.

## Results

| command | result | counts | notes |
|---|---|---|---|
| cargo test sys/src/lib/r9-nixcfg | PASS | 117 passed / 0 failed | |
| cargo clippy --all-targets sys/src/lib/r9-nixcfg | PASS | 0 warn / 0 err | |
| cargo test tools/nixcfg-parity | PASS | 4 passed / 0 failed | |
| cargo clippy --all-targets tools/nixcfg-parity | PASS | 0 warn / 0 err | |
| cargo test sys/src/libstd_r9/examples/r9-rebuild | PASS | 43 passed / 0 failed | |
| cargo clippy --all-targets .../r9-rebuild | PASS | 0 warn / 0 err | |
| cargo test sys/src/lib/r9-draw | PASS | 39 passed / 0 failed | |
| cargo clippy --all-targets sys/src/lib/r9-draw | PASS | 0 warn / 0 err | |
| cargo test sys/src/libstd_r9/examples/guitools | PRE-EXISTING FAILURE | 75 passed / 1 failed (no-fail-fast) | `tests/wire.rs::a_vt_frame_reaches_the_draw_transport` panics at tests/wire.rs:112: `left: Some(121) right: Some(98)`, so the first draw byte is `y`, not `b`. Deterministic. |
| cargo clippy --all-targets .../guitools | PASS | 0 warn / 0 err | |
| cargo test sys/src/libstd_r9/examples/rio | PASS | 26 passed / 0 failed | |
| cargo clippy --all-targets .../rio | PASS (warnings) | 16 warning lines (11 distinct: 9 lib, 2 bin) / 0 err | 6x `unexpected cfg condition value: r9` (src/desktop.rs, src/main.rs), 4x collapsible `if`, 1x derivable `impl`. All are pre-existing. |
| cargo test sys/src/lib/r9-gpui | PASS | 20 passed / 0 failed | |
| cargo clippy --all-targets sys/src/lib/r9-gpui | PASS | 0 warn / 0 err | |
| cargo test sys/src/libstd_r9/examples/inst | PRE-EXISTING FAILURE (env-dependent) | 29 passed / 2 failed (no-fail-fast); 31 / 0 with `TMPDIR=/tmp` | `tests/cli.rs::install_invokes_r9_rebuild_with_the_staged_configuration` and `install_argv_obeys_the_exec_argument_ceiling` fail: "argv element '/var/folders/.../T/...' is 109 (105) bytes; safe cap is 96". The macOS `$TMPDIR` path is too long. Both pass with `TMPDIR=/tmp`. |
| cargo clippy --all-targets .../inst | PASS | 0 warn / 0 err | |
| cargo test sys/src/libstd_r9/examples/acme | PASS | 31 passed / 0 failed | Has its own Cargo.toml |
| cargo clippy --all-targets .../acme | PASS | 0 warn / 0 err | |
| cargo test tools/r9term (workspace incl. crates/r9term-draw) | PASS | 92 passed / 0 failed | Ran at the workspace root; r9term-draw has no workspace of its own |
| cargo clippy --all-targets tools/r9term | PASS | 0 warn / 0 err | |
| cargo test sys/src/lib/r9-desktop-config | PASS (0 tests) | 0 passed / 0 failed | New contract crate: compiles, but has no tests yet |
| cargo clippy --all-targets sys/src/lib/r9-desktop-config | PASS | 0 warn / 0 err | |
| cargo xtask test-user | PASS | 22 test legs, 660 tests; 9 host shell builds | Exercises r9-rebuild: `USER_CORES` and `USER_SHELLS` in xtask/src/testuser.rs list it (`test --lib` with 3 tests, plus `build --bin r9-rebuild`). It also covers r9term-{proto,draw,vfs,android-ffi} (draw: 14). It does NOT cover r9-nixcfg, r9-draw, guitools, rio, r9-gpui, inst, acme, or r9-desktop-config. `cargo xtask test` calls testuser::run after the kernel, port, crypto and xtask legs. |
| cargo xtask check | PASS | rc=0 | 1 future-incompat warning on nix-store `core` (toolchain, not repo) |
| nix flake check --no-build | PASS | 33 outputs checked, rc=0 | aarch64-darwin only; linux systems were omitted (no `--all-systems`). `lib` output is unchecked. |
| python3 tools/r9-toolchain/scripts/audit_licenses.py | PASS | 499 third-party crates, 499/499 THIRD_PARTY_LICENSES coverage, 0 copyleft elected | |
| cargo run tools/retire-check -- --root . --strict | PASS | RETIRE-01..05 all PASS | |
| nix run .#boot-r9-desktop (and other boot-*) | NOT RUN | n/a | Not run, by instruction. See the runner notes below. |

## Boot runner notes (not executed)

- The flake defines `apps.aarch64-darwin.boot-r9-desktop` (flake.nix ~L1111), which runs `nix/gates/boot-r9-desktop.sh`. It is built from `kernel-virt-desktop-release` and runs on `desktopQemu` (qemu-virgl on Darwin).
- It requires `R9_KERNEL_PKG`, which the app exports. It boots with `R9_ACCEL=auto` (hvf on darwin-aarch64), 4 CPUs and 1024M by default.
- Display/input venue: `R9_DISPLAY` defaults to `cocoa,gl=off` on Darwin, so it needs a GUI session. Graphical runs attach a keyboard and tablet, and audio goes to coreaudio. `R9_DISPLAY=none` gives a headless serial-console venue.
- The 2D virtio-gpu-pci device is the default. Guest cpusrv is forwarded to host loopback port 1564.
- Other boot gates (boot-r9, boot-r9-smoke, boot-virt, the mesh-*, swap* and tier1 gates, and so on) also exist as flake apps. All of them evaluate under `nix flake check`.

## Pre-existing failures to ignore when judging regressions

1. guitools `tests/wire.rs::a_vt_frame_reaches_the_draw_transport` (first byte 121 vs 98).
2. inst `tests/cli.rs` two argv-length tests. These fail only under the long macOS `$TMPDIR` and pass with `TMPDIR=/tmp`.
3. rio clippy: 11 distinct warnings (cfg `r9`, collapsible_if, derivable_impls).
