# r9
[Plan 9](https://plan9.io/plan9/) in Rust

<p align="center">
  <img src="docs/img/plan-r.svg" alt="A TOP SECRET dispatch sheet bearing a large boxed letter R: Plan R authenticated, proceed with r9" width="560">
</p>

R9 is a reimplementation of the plan9 kernel in Rust.  It is
not only inspired by but in many ways derived from the original
[Plan 9](https://plan9.io/plan9/) source code.

## Building

We use `cargo` and the `xtask` pattern to build the kernel.

To build r9 for x86_64, we assume you have cloned the git repository
somewhere convenient.  Then simply change into the top-level
directory and, `cargo xtask build --arch x86-64`.

To build for aarch64, run `cargo xtask build --arch aarch64` (supported platforms: Raspberry Pi 3B, Raspberry Pi 4B via `--config raspi4b`, and qemu's `virt` machine via `--config virt`).

There are other useful `xtask` subcommands; run
`cargo xtask help` to see what is available.

### Programs with `std`

A program written with ordinary Rust — `std`, no `#![no_std]`, no libc —
builds for r9's userland (Phase 9):

```
cargo xtask std --arch x86-64 --program rhello
nix run .#boot-r9-std-x64
```

The first builds `sys/src/libstd_r9/examples/rhello` into an ELF64
(`target/std/x86_64/rhello.elf`): upstream `std` with a small r9 overlay
applied to a copy of the pinned toolchain's sources, `cargo -Zbuild-std`
against it, and a link of its own that keeps the program's symbols and no
DWARF.  The kernel loads it by its program headers (plan 09-18; until
2026-12-06 a converter turned it into a Plan 9 `a.out`), and
`cargo xtask symbolize <elf> pc=0x…` names a fault's address through
those symbols.  The second boots the chain image
— which carries it as `rhello`, the image's first r9-built member (the
owner's decision of 2026-11-29) — and requires what it prints.  The overlay,
the target, the link layout and the unsafe policy are described in
`sys/src/libstd_r9/README.md`.

The `std` has a test suite of its own (plan 09-13, STD-07):
`sys/src/libstd_r9/tests` is one libtest binary, a member of the chain
image (`/amd64/bin/stdsuite`), and the suite gate runs it and then
upstream's own tests of the `std` — `library/std/tests` of the pinned
nightly, built for r9 into an image of the gate's own — holding each
binary to what is pinned for it:

```
cargo xtask std --arch x86-64 --test tests --program stdsuite
nix run .#boot-r9-std-suite-x64
```

What upstream's tests came to is `sys/src/libstd_r9/upstream/RESULTS.md`.

Right now, r9 is not self-hosting.

## Runtime Dependencies

`cargo xtask dist`, which `cargo xtask qemu` depends on, requires `llvm-objcopy`. 
This is expected to live in the rust toolchain path.  You can install by running:
```
rustup component add llvm-tools
```

If you get `No such file or directory (os error 2)` messages, 
then install `llvm` separate from the rust toolchain and set:
```
OBJCOPY=$(which llvm-objcopy) cargo xtask qemukvm
```

If `No such file or directory (os error 2)` messages persist, 
check to ensure `qemu` or `qemu-kvm` is installed and the 
`qemu-system-x86_64` binary is in your path (or `qemu-system-aarch64` in the case of aarch64).

## Boot-test / ureg-check environment contract

`cargo xtask boot-test` (any profile), `cargo xtask ureg-check`, and `cargo xtask initrd` require the `R9_HARVEY_DIR` environment variable naming a Harvey checkout (it must contain `arm64/include/ureg.h`; the initrd bake additionally needs `build/aarch64/smoke-out/` (261103-p64's split — the smoke stage's dedicated dir) + `.build/bin/mkpaqfs`). Unset or empty is a hard error naming the variable — there is no `../harvey` default (Phase 5, D-10: r9 knows nothing about sibling checkouts by default).

## Nix packages

With flakes enabled, `nix build .#kernel-virt` builds the shell-capable aarch64 kernel in a sandbox (the virtshell profile, debug, toolchain pinned by `rust-toolchain.toml`) and installs `kernel-virt.elf` plus `aarch64/lib/virt-gicv2.dtb` and `aarch64/lib/virt-gicv3.dtb` — the artifact Harvey's flake consumes as `inputs.r9.packages.<system>.kernel-virt` (Phase 5, D-11).  The kernel dispatches its GIC driver on the DTB's compatible string, so one ELF serves both machine shapes; Harvey's boot apps pick gicv3 + `-accel hvf -cpu host` on darwin-aarch64 (gicv3 + TCG elsewhere).

## Running on Qemu

R9 can be run using qemu for the various supported architectures:

|Arch|Platform|Commandline|
|----|--------|-----------|
|aarch64|raspi3b|cargo xtask qemu --arch aarch64 --verbose|
|aarch64|raspi4b|cargo xtask qemu --arch aarch64 --config raspi4b --verbose|
|aarch64|virt|cargo xtask qemu --arch aarch64 --config virt|
|aarch64|virt (boot-test harness)|cargo xtask boot-test --arch aarch64 --config virt|
|aarch64|virt (kernel-panic profile)|cargo xtask boot-test --arch aarch64 --config virtpanic|
|aarch64|virt (userspace-exec, SC#2)|cargo xtask boot-test --arch aarch64 --config virtexec|
|aarch64|virt (preemptive multi-proc smoke)|cargo xtask boot-test --arch aarch64 --config virtmulti|
|aarch64|virt (notes smoke, SC#4)|cargo xtask boot-test --arch aarch64 --config virtnotes|
|aarch64|virtshell (Harvey boot chain: pid 1 = `/boot/boot`)|built by `cargo xtask build --arch aarch64 --config virtshell` — not a boot-test profile: its paqfs image is baked and delivered Harvey-side (see `packages.kernel-virt` below; Harvey's `nix run .#boot-r9` boots it to an interactive `/bin/rc`)|
|x86-64|q35|cargo xtask qemu --arch x86-64 --verbose|
|x86-64 (with kvm)|q35|cargo xtask qemu --arch x86-64 --kvm --verbose|
|riscv|virt|cargo xtask qemu --arch riscv64 --verbose|

## Running on Real Hardware™️

R9 has been run on the following hardware to a greater or lesser degree:
- Raspberry Pi 4 (Gets as far as printing 'r9' via the miniuart)

### Raspberry Pi, Netboot

Assuming you can set up a TFTP server (good luck, it's incredibly fiddly, but for what it's worth, dnsmasq can work occasionally), and assuming the location of your netboot directory, you can build and copy the binary using the following command:
```
cargo xtask dist --arch aarch64 --verbose && cp target/aarch64-unknown-none-elf/debug/aarch64-qemu.gz ../netboot/kernel8.img
```

This copies a compressed binary, which should be much faster to copy across the network.

The Raspberry Pi firmware loads `config.txt` before the kernel.  Here we can set which UART to use, amongst other things.  The following contents will set up to use the miniuart:
```
enable_uart=1
core_freq_min=500
```