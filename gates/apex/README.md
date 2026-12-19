# `gates/apex` — live APEX static ELF64 gate (Phase 15)

Proves `SELF-03`/`SELF-04` on live r9: the Clang + `ld.lld` static ELF64
C and C++ programs linked against `vendor/apex/libapex.a` boot and run
inside the `aarch64` virtshell kernel, print their pass markers, and exit
0.

```
gates/apex/
├── apex-smoke-a64.sh      build, validate, overlay, boot, assert
├── apex-smoke-a64.expect  the serial driver
├── apex-cxx17-smoke-a64.sh    C++17 libc++/libc++abi live gate
├── lld-live-a64.sh        P1B: native rust-lld links and runs tiny.o twice
├── bootstrap-vs-apex-a64.sh   SELF-05: carried 7c/7a/7l beside APEX
├── bootstrap-vs-apex-a64.expect
├── p9hello.c              the native Plan 9 C program
├── p9tiny.s               the carried 7a's own input
└── README.md
```

## Usage

From the repository root:

```sh
nix develop -c gates/apex/apex-smoke-a64.sh
R9_ACCEL=tcg nix develop -c gates/apex/apex-smoke-a64.sh
nix develop -c gates/apex/lld-live-a64.sh
nix develop -c gates/apex/bootstrap-vs-apex-a64.sh
R9_ACCEL=tcg nix develop -c gates/apex/bootstrap-vs-apex-a64.sh
```

The scripts re-enter the root devshell itself when `qemu-system-aarch64`,
`fdtput`, `expect`, `cargo`, `python3` or `nm` is missing (and `SELF-05`
also when `R9_HARVEY_DIR_ARM64` is unset), so a plain invocation also
works when `nix` is on `PATH`.

## What it does

1. Builds `libapex.a` and the C/C++ smokes in
   `nix develop ./vendor/apex` (`make check`).
2. Builds `tools/r9-toolchain/crates/r9-elfcheck` and runs it with
   `--deny-warnings` over all four APEX ELFs
   (`{x86_64,aarch64}` × `{c,cpp}`): static ELF64 ET_EXEC, the
   `STD-K06` loader contract, zero undefined symbols, and no
   APEX/classic-APE runtime mixing.
3. Assembles the committed `bootfs` image (`cargo xtask image`) and copies
   its staging tree to a throwaway directory.  The two aarch64 ELFs are
   installed at `/arm64/bin/apex_c_smoke` and
   `/arm64/bin/apex_cpp_smoke`; the host `mkpaqfs` bakes the disposable
   `.paq`.  No committed manifest or staging tree is modified.
4. Patches a throwaway copy of `virt-gicv3.dtb` with the initrd range and
   boots QEMU (`-M virt,gic-version=3`, HVF on darwin-aarch64 by default,
   TCG otherwise).
5. From `rc`, runs both programs and asserts:
   - C: `apex-c: malloc ok`, `calloc ok`, `realloc ok`, `segattach ok`,
     `free ok`, `alloc ok`, `string ok`, `snprintf ok`, `printf ok`,
     `write ok`, `stdio ok`, `file ok`, `sort ok`, `misc ok`, and
     `apex c smoke: ... failures=0`.
   - C++: `apex-cpp: new-template ok`, `virtual ok`, `new-delete ok`,
     `string ok`, `raii ok`, and
     `apex cpp smoke: apex-cpp:7 ... failures=0`.
   - Each process posts a clean exit-0 wait record:
     `process N exited: ""` (the driver boots with `debug=proc`).
   - No `user fault`, `panicked at`, kernel panic, bad-fd or failed check
     anywhere in the capture.

## `P1B`: native `rust-lld` live gate

`lld-live-a64.sh` validates the built aarch64 `rust-lld` with
`r9-elfcheck --deny-warnings`, overlays the binary, a tiny
freestanding `tiny.o` and `vendor/apex/ld/aarch64-r9-user.ld` into a
disposable bootfs, boots QEMU, runs `/tmp/rust-lld -flavor gnu ...`
twice on live r9, executes each `/tmp/linked.elf`, and checks the
`lld-live: hello from native rust-lld` marker, exit-0 wait records,
and absence of fault markers.  The binary path defaults to
`target/stage0-lld/aarch64/sysroot/lib/rustlib/aarch64-unknown-r9/bin/rust-lld`
and can be overridden with `R9_RUST_LLD`.

## `SELF-05`: carried bootstrap beside APEX

`bootstrap-vs-apex-a64.sh` proves the two C runtimes live together in one
r9 session without being mixed in one binary:

1. Stages the carried Harvey `7c`/`7a`/`7l`, `/arm64/include`,
   `/arm64/lib/libc.a`, the pinned `/sys/include`, `/tmp/p9hello.c`,
   `/tmp/p9tiny.s` and a writable `/n/tmp` into the disposable
   bootfs overlay, beside the two aarch64 APEX ELFs.
2. From `rc` runs
   `7c /tmp/p9hello.c && 7a /tmp/p9tiny.s && 7l -o p9hello p9hello.7 p9tiny.7 && ./p9hello`
   and asserts `p9hello: bootstrap 7c/7l native Plan 9 C ok` plus the
   clean exit-0 wait record.
3. Runs `/arm64/bin/apex_c_smoke` and `/arm64/bin/apex_cpp_smoke` in the
   same session and asserts their pass markers and exit-0 records.
4. On the host, runs `r9-elfcheck --deny-warnings` over all four APEX
   ELFs, rejects any `RUNTIME-MIX` finding, and checks with `nm` that
   each carries an APEX marker and no classic-APE marker.

## Env

| Variable | Default |
| --- | --- |
| `R9_KERNEL_PKG` | `nix build .#kernel-virt` |
| `R9_KERNEL` | `$R9_KERNEL_PKG/kernel-virt.elf` |
| `R9_DTB_SRC` | `$R9_KERNEL_PKG/aarch64/lib/virt-gicv3.dtb` |
| `R9_MKPAQFS` | `nix build .#r9-mkpaqfs` |
| `R9_QEMU` | `qemu-system-aarch64` |
| `R9_ACCEL` | `auto` (`hvf` on darwin-aarch64, else `tcg`) |
| `R9_SMP` | `2` |
| `R9_GATE_OUT` | `target/gates/apex-smoke-a64` |
| `R9_SMOKE_LOG` | `$R9_GATE_OUT/apex-smoke-a64.log` |
| `R9_APEX_SKIP_BUILD` | unset (rebuild) |
| `R9_APEX_SKIP_IMAGE` | unset (reassemble bootfs) |
| `R9_APEX_SKIP_ELFCHECK` | unset (run the checker) |
| `R9_HARVEY_DIR_ARM64` | required by `SELF-05` (the flake devshell exports it) |
| `R9_HARVEY_SRC` | `nix flake archive`'s `harvey` input (for `/sys/include`) |
| `R9_BOOTSTRAP_SKIP_BUILD` | unset (rebuild APEX) |
| `R9_BOOTSTRAP_SKIP_IMAGE` | unset (reassemble bootfs) |
| `R9_BOOTSTRAP_SKIP_ELFCHECK` | unset (run the checker) |

## Boundaries

Everything is isolated to `vendor/apex/`, `tools/r9-toolchain/` and this
directory.  The gate never writes to `port/`, `ds/`, `x86_64/`,
`aarch64/`, `xtask/manifests/`, `flake.nix` or the Phase 6/11/M.1 trees.
The only runtime files touched are the APEX r9 seam and the generated
syscall stubs; the RED → GREEN history is in `vendor/apex/README.md`.

The capture is kept at `$R9_SMOKE_LOG` on success and failure.  A failed
stage is named on stderr; the driver kills the QEMU process group on
every exit path.
