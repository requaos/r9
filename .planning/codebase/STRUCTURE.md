---
last_mapped_commit: 9f8125c69f8fef08a37dc56486e0047fbf19e024
last_mapped_at: 2026-11-30
---
# Codebase Structure

**Analysis Date:** 2026-11-30

## Directory Layout

```
r9/
├── Cargo.toml                 # Workspace: members, workspace lints, check-cfg list, panic=abort profiles
├── Cargo.lock                 # Locked dependency set (the supply-chain record)
├── rust-toolchain.toml        # nightly-2026-01-30 + rustfmt/rust-src/clippy/llvm-tools + the three *-unknown-none targets
├── rustfmt.toml               # edition 2024, use_small_heuristics = Max, Unix newlines
├── .cargo/config.toml         # alias: xtask = "run --package xtask --"
├── flake.nix / flake.lock     # packages (kernel-x64, kernel-virt, harvey-tree-*, iso builder), apps (boot-r9-*), devShell, checks
├── README.md                  # Build/run matrix, env contract, Nix packages
├── HowItWorks.md              # Per-subsystem flow narrative (aarch64, port, userland std) — update on material change
├── UNSAFE-AUDIT.md            # Canonical inventory of every remaining unsafe site (eliminated | encapsulated | floor)
├── LICENSE
│
├── port/                      # CRATE: the machine-independent kernel (lib, no_std)
│   ├── Cargo.toml             # deps: bitflags, miniz_oxide, adler2, smoltcp, crypto, ds; [lints] workspace = true
│   ├── src/
│   │   ├── lib.rs             # Module list; every module `#[forbid(unsafe_code)]` except the named floors; re-exports `setops`, `tpht`
│   │   ├── dat.rs             # Chan, Qid, DEV_* indices, O*/M*/QT* constants, StatWriter, the unimplemented `Dev` skeleton
│   │   ├── namec.rs  pgrp.rs  fdgrp.rs  rfork.rs  rendez.rs      # namespace core
│   │   ├── devcons.rs devenv.rs devproc.rs devpipe.rs devdup.rs devsrv.rs devroot.rs devmnt.rs
│   │   ├── devether.rs devip.rs  devip/{arp,conv,ipifc,medium,netlog,phyadapt,proto,route,stack,waker}.rs
│   │   ├── devsd.rs             # the disk device `#S` (Phase 13, plan 13-01): Harvey's devsd.c as it behaves over the arch side's SdDriverOps; one transfer at a time a unit
│   │   ├── devcap.rs devssl.rs hmacsha1.rs rc4.rs aead_loop.rs   # capability / ssl / 9P2000.aead loopback
│   │   ├── chan.rs chan/{msg,tlv,transport,wire}.rs  fid.rs      # 9P2000.aead envelope + fid table
│   │   ├── mcslock.rs smp.rs sched.rs                            # locks, lock ranks, SMP core, run queues
│   │   ├── palloc.rs pagecache.rs proclog.rs framestore.rs superpage.rs pagealloc.rs(PageAllocError)  # memory
│   │   ├── allocator.rs globalalloc.rs bitmapalloc.rs            # kernel heap (QuickFit) + GlobalAlloc shim
│   │   ├── paqfs.rs fdt.rs virtio.rs netif.rs mem.rs maths.rs    # formats, firmware tree, transport, types
│   │   └── *_tests.rs          # crate-root cfg(test) modules (allocator_tests, virtio_tests, devether_tests, rx_chain_tests, devip_tests, namec_tests, devcap_tests, devssl_tests, virtio_blk_tests, devsd_tests)
│   ├── tests/                  # host integration tests: devcons_test.rs, devenv_test.rs, devmnt_test.rs, namespace_test.rs, aead_*.rs, paqfs_test.rs, fdt_test.rs, devsd_heap_rank.rs (D-26's trip through a ranked heap, plan 13-01) …
│   │   ├── common/aead_link.rs # shared 9P test transport
│   │   └── fixtures/           # probe-tree.paq + its source tree
│   └── lib/test/fdt/           # FDT fixture (.dts + .dtb)
│
├── x86_64/                     # CRATE: the q35 kernel (bin, no_std, default-target x86_64-unknown-none)
│   ├── Cargo.toml              # deps: bitstruct, x86, port, seq-macro, zerocopy, bit_field, static_assertions
│   ├── lib/                    # kernel.ld, config_q35*.toml (9 profiles), config_default.toml, grub.cfg, q35-mcfg-moved.bin
│   └── src/
│       ├── main.rs             # `main` (BSP entry), `ap_main`, `exec_prologue`, `exec_bootstrap`, `start_aps_and_self_check`
│       ├── l.S  ap_trampoline.S  runtime.rs  allocator.rs
│       ├── dat.rs cpu.rs seg.rs directmap.rs entropy.rs pio.rs uart16550.rs
│       ├── trap.rs syscall.rs proc.rs  fault.rs (mounted as proc::fault)  exec.rs usermem.rs swtch.rs fpu.rs
│       ├── pagealloc.rs kstack.rs maplog.rs attach.rs
│       ├── platform/mod.rs     # cfg(platform = "q35") dispatch; both arms compile q35
│       └── platform/q35/       # acpi.rs mb2.rs pci.rs lapic.rs ioapic.rs timer.rs rtc.rs dmar.rs devcons.rs netgate.rs churngate.rs
│                               # pci.rs: the NIC (Phase 7) and the virtio-blk disks (Phase 13, plan 13-01 — the walk, the bind, the interrupt)
│
├── aarch64/                    # CRATE: the virt/raspi kernel (bin, no_std, default-target aarch64-unknown-none)
│   ├── Cargo.toml              # deps: aarch64-cpu, bitstruct, port, num_enum
│   ├── lib/                    # kernel.ld, config_virt*.toml (12) + config_default/raspi4b.toml, virt-gicv{2,2-lowecam,3}.{dts,dtb}, bcm2710/2711 dtb/dts, probe-initrd.txt
│   └── src/
│       ├── main.rs             # `main9`, `secondary_main`, `exec_prologue_with_bootargs`, `exec_bootstrap`, `start_secondaries_and_self_check`
│       ├── l.S  trap.S  swtch.S  swtch.rs  runtime.rs  allocator.rs  param.rs(KZERO)  io.rs  regblock.rs  registers.rs
│       ├── trap.rs syscall.rs proc.rs fault.rs exec.rs usermem.rs fpu.rs textcopy.rs
│       ├── vm.rs vmdebug.rs kmem.rs kstack.rs pagealloc.rs maplog.rs attach.rs smp.rs deviceutil.rs
│       ├── pre_mmu/            # vminit.rs util.rs mod.rs — page tables before the MMU is on
│       ├── platform/mod.rs     # cfg(platform) dispatch among virt / raspi4b / raspi3b (fallback)
│       └── platform/{virt,raspi3b,raspi4b}/   # virt: gic/{mod,gicv2,gicv3}.rs pl011.rs timer.rs rtc.rs pci.rs devcons.rs bootconf.rs churngate.rs
│                                               # virt/pci.rs: the NIC and, since plan 13-01, the virtio-blk disks (the walk past the NIC, the BAR in the DTB's window, the interrupt)
│                                               # raspi3b: mailbox.rs uartmini.rs uartpl011.rs devcons.rs
│
├── riscv64/                    # CRATE: bring-up stub (bin); not compiled by any gate
│   ├── Cargo.toml  README.md   lib/kernel.ld  lib/config_default.toml
│   └── src/ main.rs l.S sbi.rs uart16550.rs runtime.rs allocator.rs  platform/mod.rs  platform/{virt,nezha}/{mod,devcons}.rs
│
├── crypto/                     # CRATE: 9P2000.aead primitives (lib, no_std, forbid(unsafe_code))
│   ├── Cargo.toml              # pinned sha2/hmac/hkdf/chacha20/blake3/zeroize, default-features off
│   ├── src/ lib.rs kdf.rs key.rs mac.rs page.rs session.rs
│   └── tests/ blake3_vectors.rs keys.rs rfc4231.rs rfc5869.rs rfc8439.rs session.rs  vectors/blake3_test_vectors.json
│
├── ds/                         # CRATE: data structures (lib, no_std)
│   ├── Cargo.toml              # no runtime deps; [dev-dependencies] roaring = 0.11.5 (test oracle)
│   └── src/ lib.rs roaring.rs slab.rs setops.rs setops_simd.rs clientset.rs  tpht/{mod,flattened,chained,growing,store,measure,feistel}.rs
│
├── xtask/                      # CRATE: host build/gate task runner (std)
│   ├── Cargo.toml              # clap, serde, target-lexicon, toml; default-run = "xtask"
│   ├── src/
│   │   ├── main.rs             # clap tree + step structs (BuildStep, TestStep, ClippyStep, BootTestStep, ImageStep, StdStep …)
│   │   ├── lib.rs              # Arch, Profile, DynError/Result, env_or; `pub mod` list for the lib consumers
│   │   ├── config.rs           # Configuration schema + TOML → cfg/qemu argv emission + the ONE netdev_args builder
│   │   ├── image.rs            # manifest parser, drift/provenance checks, stage-and-bake assembler
│   │   ├── gate.rs             # `cargo xtask gate` controller (rio golden invariant)
│   │   ├── lintcontract.rs     # R1–R7 static scans, run by `cargo xtask test`
│   │   ├── harvey.rs           # the ONE Harvey-tree resolver (R9_HARVEY_DIR precedence, realise-on-first-use, stamp check)
│   │   ├── std_overlay.rs std_build.rs std_upstream.rs symbolize.rs   # `cargo xtask std`; upstream's own tests of the std (the suite gate's table, pins and verdict); `symbolize`
│   │   ├── uregcheck.rs rforkh.rs test9p.rs miri.rs pcap.rs
│   │   └── bin/r9-netdev-args.rs   # exported netdev argv emitter (flake input)
│   ├── manifests/amd64/        # chain.toml cpu.toml auth.toml net.toml services.toml tier.toml churn.toml … (one per image)
│   ├── manifests/arm64/        # bootfs.toml smoke.toml libraries.toml
│   ├── doc/config_example.toml
│   └── tests/threat_model.rs
│
├── sys/                        # userland sources (not a workspace member)
│   ├── include/rfork.h         # GENERATED from port/src/rfork.rs by `cargo xtask rfork-header`
│   └── src/libstd_r9/
│       ├── README.md           # the overlay's design and build recipe
│       ├── targets/x86_64-unknown-r9.json
│       ├── ld/x86_64-r9-user.ld
│       ├── overlay/files/std/src/       # path-for-path with std's tree: os/{fd,r9}/ (signature dirs) and sys/ (pal/r9, alloc, fs, thread, sync, time, process, env, pipe, net, …; 33 overlay edits)
│       ├── tests/              # the std's own suite (plan 09-13): the package `stdsuite`, a libtest target — a module per backend under tests/stdsuite/
│       ├── upstream/RESULTS.md   # what upstream's own tests came to in the suite gate's capture (generated between two markers)
│       └── examples/            # one Cargo project each: 31 programs and the two libraries `cmdlib` and `r9-9p`; Phase 11 added `cat`, `echo`, `ls`, `bind`, `mount`, `rc` and `clitest` (plans 11-02…11-12); 8 are RAW programs under `#![no_std]` (bigblock, elftest, perfbench, sdtest, segshare, segtest, semrace, swapstress)
│
├── gates/                      # expect drivers (the gate legs)
│   ├── x86_64/                 # smoke-r9, smoke-r9-net, smoke-r9-auth, cpu-bringup, services-r9, tier1-r9, churn-r9, smp-stress, mem-pressure, stress-r9, netsoak-r9, large-memory, drawterm-gate, std-r9, sd-r9 (.expect)
│   └── aarch64/                # smoke-r9, smoke-r9-net, cpu-r9, tier1-r9, smp-stress, mem-pressure, drive-r9, sd-r9 (.expect)
│
├── nix/
│   ├── gates/                  # one launcher .sh per gate app (boot-r9.sh, boot-r9-x64.sh, smoke-r9*.sh, std-r9-x64.sh, …) + net-doctor.sh + host-echo.c
│   ├── harvey/                 # build-env.nix reference.nix tree-amd64.nix tree-arm64.nix mkpaqfs.nix authdomain-gen.nix
│   └── grub2-efi-leave-module-pages-alone.patch
│
├── lib/                        # bare-metal target specs: aarch64-unknown-none-elf.json, x86_64-unknown-none-elf.json, riscv64-unknown-none-elf.json
├── docs/                       # devip-contract.md, harvey-supply.md, threat-model.md, plan_r9_architecture_code_compendium_v3_0.md, r9_implementation_guide_for_agentic_developers_v3_0.md, img/
├── scripts/                    # kvm-ap-debug.sh, kvm-evidence.sh (KVM-host debugging aids)
├── .github/workflows/          # xtask.yml (lint, tests, build-*, boot-test-x86-64), gates.yml (one job per flake app)
├── .vscode/                    # launch.json, settings.json
├── .planning/                  # planning records (see Special Directories)
├── target/  result/  graphify-out/   # gitignored build outputs
└── .git/
```

## Directory Purposes

**`port/src/`:**
- Purpose: every machine-independent kernel subsystem; the only crate both arch kernels share.
- Contains: one `dev<name>.rs` per device; the namespace trio (`namec.rs`, `pgrp.rs`, `fdgrp.rs`) and `dat.rs`; kernel core (`mcslock.rs`, `smp.rs`, `sched.rs`, `palloc.rs`, `pagecache.rs`, `proclog.rs`, `framestore.rs`, `allocator.rs`, `globalalloc.rs`); the 9P2000.aead stack (`chan.rs` + `chan/`, `fid.rs`, `aead_loop.rs`); format parsers (`paqfs.rs`, `fdt.rs`, `elf.rs`); the process image's table (`image.rs`); transport (`virtio.rs`, `netif.rs`, `devip/`).
- Key files: `port/src/lib.rs` (the authoritative module list and forbid map), `port/src/dat.rs` (Chan + `DEV_*`), `port/src/namec.rs` (device registry), `port/src/smp.rs` (lock-rank table, `SmpArch`).

**`x86_64/src/` and `aarch64/src/`:**
- Purpose: the architecture halves — boot, traps, page tables, process table, syscall table, drivers.
- Contains: `main.rs` (entry + hook registration), `l.S`, `trap.rs` (+ `trap.S` on aarch64), `proc.rs`, `syscall.rs`, `exec.rs`, `fault.rs`, `usermem.rs`, `smp.rs`, `fpu.rs`, `kstack.rs`, `maplog.rs`, `attach.rs`, `pagealloc.rs`, and `platform/<board>/`.
- Key files: the `exec_prologue*` function in each `main.rs` is where every `port::dev*::set_*` hook registration lives — both must be edited together.
- Asymmetry to respect: x86_64 mounts `fault.rs` as `proc::fault` (`#[path]` at `x86_64/src/proc.rs:102`); aarch64 declares `mod fault;` at the crate root. x86_64 has `directmap.rs`/`seg.rs`/`cpu.rs`/`entropy.rs`/`dat.rs (Mach)`; aarch64 has `vm.rs`/`kmem.rs`/`pre_mmu/`/`regblock.rs`/`registers.rs`/`textcopy.rs`/`deviceutil.rs`.

**`<arch>/lib/`:**
- Purpose: everything the build lays beside the kernel: linker script, one `config_<name>.toml` per boot profile, firmware blobs (DTB/DTS, GRUB config), target-specific data.
- Key files: `x86_64/lib/kernel.ld`, `x86_64/lib/config_q35cpu.toml` (the CI clippy profile), `aarch64/lib/config_virtshell.toml` (the packaged kernel's profile), `aarch64/lib/virt-gicv2.dtb`.

**`xtask/src/`:**
- Purpose: the build system. `main.rs` is the clap front-end and step structs; `lib.rs` holds the shared types and the library modules (`config`, `harvey`, `image`, `lintcontract`, `std_*`, `symbolize`, `uregcheck`, `rforkh`, `test9p`, `miri`) that both bins consume.
- Key files: `xtask/src/config.rs` (profile schema → cfg/qemu argv), `xtask/src/image.rs` (manifest → paqfs), `xtask/src/lintcontract.rs` (the crate-boundary rules as tests).

**`xtask/manifests/<objtype>/`:**
- Purpose: declarative image membership. `schema = 1`, `arch`, `image`, then `[[dir]]`, `[[file]]` (`path`, `source = "harvey" | "rust"`, `from`, `mode`), `[[library]]`; every file maps to a tree file by sha256 and an unmatched entry fails.
- Key files: `xtask/manifests/amd64/chain.toml` (the image every x86_64 shell gate boots; carries 21 `rust` members — `rhello` and `segtest` the first, `stdsuite` of plan 09-13 the latest), `xtask/manifests/amd64/suite.toml` (the suite gate's image: the chain's entries and upstream's own tests under `/t`; generated by `cargo xtask std-upstream-manifest` and tracked), `xtask/manifests/amd64/{cpu,auth,services,tier}.toml` (each replaces `/amd64/bin/hfactotum` with `target/std/x86_64/factotum.elf` via `replaces = "amd64/bin/auth/factotum"` since plan 06-01).

**`gates/<arch>/` and `nix/gates/`:**
- Purpose: `gates/<arch>/<name>.expect` is the test (spawn QEMU, type, assert markers, exit 0/1/2); `nix/gates/<name>.sh` is the launcher (check env contract, assemble image, compose ISO, run the driver). One launcher per flake `apps.<system>.boot-r9-<name>`.
- Key files: `gates/x86_64/std-r9.expect`, `gates/x86_64/smoke-r9.expect`, `nix/gates/boot-r9-x64.sh`, `nix/gates/std-r9-x64.sh`; the suite gate of plan 09-13: `gates/x86_64/std-suite.expect`, `nix/gates/std-suite-x64.sh` (the app `boot-r9-std-suite-x64`); the storage gates of plan 13-01: `gates/x86_64/sd-r9.expect`, `gates/aarch64/sd-r9.expect`, `nix/gates/sd-r9-x64.sh` (the apps `boot-r9-sd-x64` and `boot-r9-sd-high-frames-x64`), `nix/gates/sd-r9.sh` (`boot-r9-sd`).

**`sys/src/libstd_r9/`:**
- Purpose: upstream `std` + r9 backends. Not a workspace member; built by `cargo xtask std` with `-Zbuild-std` against `target/std-overlay/library`.
- Key files: `overlay/files/std/src/sys/pal/r9/raw.rs` (syscalls), `…/pal/r9/rt.rs` (`_start`), `targets/x86_64-unknown-r9.json`, `ld/x86_64-r9-user.ld`, `examples/<name>/`.

**`lib/`:**
- Purpose: the three bare-metal target JSON specs referenced by `[build] target` in every profile TOML. (`sys/src/libstd_r9/targets/` holds the userland target separately.)

**`docs/`:**
- Purpose: design and contract documents — `devip-contract.md` (the `/net` file ABI), `harvey-supply.md` (tree supply runbook), `threat-model.md`, the v3.0 compendium and implementation guide.

## Key File Locations

**Entry Points:**
- `aarch64/src/l.S:55` (`start`) → `aarch64/src/main.rs:143` (`main9`); `aarch64/src/main.rs:611` (`secondary_main`)
- `x86_64/src/l.S:120` (`start`) → `x86_64/src/main.rs:157` (`main`); `x86_64/src/main.rs:589` (`ap_main`)
- `riscv64/src/main.rs:23` (`main9`)
- `xtask/src/main.rs:89` (`main`), `xtask/src/bin/r9-netdev-args.rs`
- `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs` (`_start`)

**Configuration:**
- `Cargo.toml`: workspace members `[aarch64, x86_64, port, riscv64, xtask, crypto, ds]`, `[workspace.lints]`, `unexpected_cfgs.check-cfg` (declare every new `dev_*`/`platform` value here first)
- `rust-toolchain.toml`, `rustfmt.toml`, `.cargo/config.toml`
- `<arch>/lib/config_<name>.toml`: profile schema in `xtask/src/config.rs` (`[build]`, `[link]`, `[config]`, `[qemu]`, `[qemu.netdev]`, `[qemu.initrd]`, `[dist]`)
- `xtask/doc/config_example.toml`: annotated example
- `flake.nix`: packages, apps, devShell (exports `R9_HARVEY_DIR_ARM64/_AMD64`, `R9_MKPAQFS`), checks
- `.github/workflows/xtask.yml`, `.github/workflows/gates.yml`
- `.vscode/launch.json`, `.vscode/settings.json`

**Core Logic:**
- Device registry: `port/src/namec.rs:82` (`registry_attach`), `port/src/namec.rs:157` (`dev_walk`), `port/src/dat.rs:20-53` (`DEV_*`)
- Chan type: `port/src/dat.rs:105`
- Syscall tables: `x86_64/src/syscall.rs:144`, `aarch64/src/syscall.rs:155` (55 slots, Harvey `sys.h`)
- Per-op device dispatch in the syscall layer: `sys_pread`/`sys_pwrite` in both `syscall.rs` files (`x86_64/src/syscall.rs:361`, `:417`; `aarch64/src/syscall.rs:304`, `:418`)
- Hook registration: `x86_64/src/main.rs:754` (`exec_prologue`), `aarch64/src/main.rs:874` (`exec_prologue_with_bootargs`)
- Process table: `x86_64/src/proc.rs:2343` (`PROC_TABLE`), `x86_64/src/proc.rs:2357` (`RUN_QUEUES`)
- Lock-rank table: `port/src/smp.rs:242`; lock primitives: `port/src/mcslock.rs`
- Frame pools: `port/src/palloc.rs`; page cache: `port/src/pagecache.rs`; mapping log: `port/src/proclog.rs`
- Heap: `port/src/allocator.rs`, `port/src/globalalloc.rs`, `<arch>/src/allocator.rs` (the `#[global_allocator]`)
- Lint contract: `xtask/src/lintcontract.rs:46` (`check`)

**Testing:**
- `port/tests/<module>_test.rs` — host integration tests over the public API (namespace, devices, 9P wire)
- `port/tests/aead_*.rs` + `port/tests/common/aead_link.rs` — the `9P2000.aead` wire pins (`cargo xtask test-9p`)
- `port/src/*_tests.rs` — crate-root `#[cfg(test)]` modules for code that needs `alloc`/`std` mocks beside a `forbid(unsafe_code)` module
- `crypto/tests/` — RFC known-answer vectors; `crypto/tests/vectors/`
- `ds/src/**/*.rs` — in-module `#[test]`s (Miri target: `cargo xtask miri`)
- `xtask/tests/threat_model.rs` and in-module tests in `xtask/src/*.rs`
- `<arch>/src/**/*.rs` — in-module `#[cfg(test)]` batteries (run on the matching host arch)
- `gates/<arch>/*.expect` — boot gates (live QEMU), driven by `nix/gates/*.sh`

## Naming Conventions

**Files:**
- Rust modules: `snake_case.rs`; a device is `dev<name>.rs` (`devcons.rs`, `devpipe.rs`, `devmnt.rs`); a submodule directory repeats the parent (`devip.rs` + `devip/`, `chan.rs` + `chan/`)
- Assembly: `l.S` (boot entry, every arch), `trap.S`, `swtch.S`, `ap_trampoline.S`
- Linker scripts: `kernel.ld` (kernel), `x86_64-r9-user.ld` (userland)
- Target specs: `lib/<triple>-unknown-none-elf.json`; userland `sys/src/libstd_r9/targets/<triple>-unknown-r9.json`
- Profiles: `<arch>/lib/config_<name>.toml`; the arch names are `x86-64`/`aarch64`/`riscv64` on the xtask command line and `x86_64`/`aarch64`/`riscv64` as directories
- Device tree: `virt-gicv{2,2-lowecam,3}.{dts,dtb}` — `.dts` is the reviewable source, `.dtb` the committed blob; regenerate on QEMU pin bumps
- Image manifests: `xtask/manifests/<objtype>/<image>.toml` (objtype = `amd64` | `arm64`, the Harvey `objtype` vocabulary)
- Host tests: `port/tests/<module>_test.rs`; crate-root unit modules `port/src/<module>_tests.rs`
- Gates: `gates/<arch>/<name>.expect`; launchers `nix/gates/<name>.sh` (x86_64 legs carry an `-x64` suffix: `smoke-r9-x64.sh`); flake apps `boot-r9-<name>` and `boot-r9-<name>-x64`
- Planning records: `.planning/phases/<NN>-<slug>/<NN>-CONTEXT.md`, `<NN>-RESEARCH.md`, `<NN>-<plan>-PLAN.md`, `<NN>-<plan>-SUMMARY.md`, `<NN>-<plan>-RED-task<k>.{log,json}`, `<NN>-OWNER-STOP-<k>.md`

**Directories:**
- `snake_case` for code; platform directories are the machine/board name: `virt`, `raspi3b`, `raspi4b`, `q35`, `nezha`
- Workspace crates are named exactly as their directory: `port`, `ds`, `crypto`, `xtask`, `x86_64`, `aarch64`, `riscv64`
- Fixture directories sit under the tests they serve: `port/tests/fixtures/`, `port/lib/test/fdt/`, `crypto/tests/vectors/`

## Where to Add New Code

**New kernel device (`#x`):**
- Implementation: `port/src/dev<name>.rs` with `#[forbid(unsafe_code)]` and the free-function surface (`attach`, `walk`, `open`, `read`, `write`, `stat`, `close`)
- Register the module in `port/src/lib.rs` (with its forbid attribute and a one-paragraph provenance comment)
- Add a `DEV_<NAME>: usize` in `port/src/dat.rs` (next free index), an arm in `port/src/namec.rs::registry_attach` (`'<rune>' => …`, `#[cfg(dev_<key>)]` if gated) and in `namec.rs::dev_walk`
- Add the `DEV_<NAME>` arms to `sys_pread`/`sys_pwrite` (and stat/close/remove as applicable) in BOTH `x86_64/src/syscall.rs` and `aarch64/src/syscall.rs`
- If the device needs the calling process, define a `<Name>Hooks` struct + `set_hooks` in the module and register it in BOTH `exec_prologue`s
- Tests: `port/tests/dev<name>_test.rs`
- If gated on a new cfg key: predeclare `cfg(dev_<key>)` in `Cargo.toml` `check-cfg`, add the key to a profile's `dev = [...]`, and add a CI build lane whose profile carries it

**New system call:**
- Handler `sys_<name>` + a `<NAME>` constant in both `x86_64/src/syscall.rs` and `aarch64/src/syscall.rs`; wire the `DISPATCH` slot; read args via `sargs`/`usermem`; return through `err()`/`frame.ax`
- Pin the table membership in the crate's host tests (`DISPATCH[n].is_some()`)
- Only implement a number a traced caller needs; keep the rest `None`

**New portable kernel subsystem:**
- Implementation: `port/src/<name>.rs` (`#![forbid(unsafe_code)]` at the `pub mod` in `lib.rs`)
- If it must hold `unsafe`: make it a named floor module mounted at the crate root (no forbid), record it in `UNSAFE-AUDIT.md`, and get the owner's written approval — `port/src` edits need owner approval
- Host tests: `port/tests/<name>_test.rs`; if they need `std`/`alloc` mocks, a crate-root `port/src/<name>_tests.rs`

**New data structure (no kernel knowledge):**
- Implementation: `ds/src/<name>.rs` with `#[forbid(unsafe_code)]` and in-module `#[test]`s; declare in `ds/src/lib.rs`
- Expose it to the arch crates only through a safe re-export module in `port/src/lib.rs` (the `setops`/`tpht` pattern) — never add `ds` to an arch `Cargo.toml`

**New platform/board:**
- Drivers: `<arch>/src/platform/<board>/` with `devcons.rs` + `mod.rs`; add the `cfg(platform = "<board>")` arm and glob re-export in `<arch>/src/platform/mod.rs`
- Profile: `<arch>/lib/config_<board>.toml` with `platform = "<board>"`; declare the value in `Cargo.toml` `check-cfg` (`riscv64` declares its own in `riscv64/Cargo.toml`)
- Firmware: commit the `.dts`/`.dtb` pair under `<arch>/lib/`
- CI: a `build-<arch>-<board>` lane in `.github/workflows/xtask.yml`

**New boot profile:**
- `<arch>/lib/config_<name>.toml`; the `--config <name>` flag selects it on every xtask subcommand
- Add a `build-*` lane if the profile is the only one that compiles some cfg-gated code

**New image:**
- Manifest: `xtask/manifests/<objtype>/<image>.toml` (derive with `cargo xtask image --arch <a> --image <name> --emit-manifest <path>` from the reference bake)
- Reference it from a profile's `[dist] module = "image:<name>"` or `[qemu.initrd] file = "image:<name>"`

**New gate:**
- Driver: `gates/<arch>/<name>.expect` (exit 0 pass, 1 named stage failure, 2 contract violation; fresh capture per run; presence assertions)
- Launcher: `nix/gates/<name>.sh` with the env contract (`R9_HARVEY_DIR_*`, `R9_KERNEL_*_PKG`, `R9_ISO_BUILDER`, `R9_MKPAQFS`, `R9_ACCEL`, `R9_SMP`, `R9_MEM`)
- App: `flake.nix` `apps.<system>.boot-r9-<name>[-x64]`
- CI: a job in `.github/workflows/gates.yml` running `nix run .#boot-r9-<name>` under explicit TCG

**New std backend (Phase 9 waves 3–4):**
- Backend file: `sys/src/libstd_r9/overlay/files/std/src/sys/<area>/r9.rs` (path-for-path with std's tree)
- Dispatch: add an exact-string anchor edit in `xtask/src/std_overlay.rs` (every anchor is counted — a moved anchor fails by name)
- Example program: `sys/src/libstd_r9/examples/<name>/` (own `Cargo.toml`), built by `cargo xtask std --arch x86-64 --program <name>`
- Image member: a `source = "rust"` entry in `xtask/manifests/amd64/chain.toml`
- Test of the std: a module under `sys/src/libstd_r9/tests/stdsuite/` (the suite crate `stdsuite`, built by `cargo xtask std --arch x86-64 --test tests --program stdsuite`); a test's fixture is an `#[ignore]`d test it runs through `support::again`
- Upstream's own test of the std: a target in `library/std/tests` is built for r9 by `xtask::std_upstream`'s table (the package written by `cargo xtask std-upstream-manifest` over the overlay's copy); its result is `cargo xtask std-upstream-report`'s row in `upstream/RESULTS.md`

**New userland-facing constant shared with C:**
- Define once in `port/src/rfork.rs` (the precedent); regenerate the header with `cargo xtask rfork-header` (writes `sys/include/rfork.h`; `--check` fails CI-style when stale)

**Utilities:**
- Kernel-side shared helpers: `port/src/maths.rs`, `port/src/mem.rs` (`PhysAddr`/`VirtRange`) — extend these rather than adding a new "util" module
- Host-side helpers: `xtask/src/lib.rs` (`env_or`, `Arch`, `Profile`)

**Planning records:**
- Phase context/research: `.planning/phases/<NN>-<slug>/<NN>-CONTEXT.md`, `<NN>-RESEARCH.md`
- Per plan: `<NN>-<plan>-PLAN.md` → `<NN>-<plan>-SUMMARY.md`, with `<NN>-<plan>-RED-task<k>.{log,json}` evidence beside them
- Debug knowledge: `.planning/debug/<topic>.md` (open), `.planning/debug/resolved/` (closed), `.planning/debug/knowledge-base.md`

## Special Directories

**`target/`:**
- Purpose: cargo build output; kernel ELFs under `target/<triple>/<profile>/`; `target/images/<arch>/<image>.paq` (assembled images); `target/std/<arch>/<program>.elf` (r9-built programs, ELF64); `target/std-overlay/library` (the overlaid `std` sources); `target/gates/<name>/` (gate captures); `target/initrd-*.dtb` (patched DTB copies)
- Generated: Yes
- Committed: No (`.gitignore`)

**`result/`:**
- Purpose: Nix build symlink
- Generated: Yes
- Committed: No

**`graphify-out/`:**
- Purpose: code-graph export from the graphify tool
- Generated: Yes
- Committed: No

**`sys/include/rfork.h`:**
- Purpose: the C header mirroring `port/src/rfork.rs` constants
- Generated: Yes (`cargo xtask rfork-header`)
- Committed: Yes (with a `--check` drift gate)

**`.planning/`:**
- Purpose: GSD planning records. Top level: `PROJECT.md`, `ROADMAP.md`, `STATE.md`, `REQUIREMENTS.md`, `MILESTONES.md`, `SCALE-AUDIT.md`, `HANDOFF.md`, `RETROSPECTIVE.md`, `INGEST-CONFLICTS.md`, `WINDOWS.md`, `rfc-9p2000-aead.md`, `ingest-manifest.yaml`; `phases/<NN>-<slug>/` (active phase records), `milestones/` (v3.0 archive + `superseded/`), `debug/`, `intel/`, `legacy/` (frozen: prior phases, prior codebase maps, the frozen WINDOWS ledger), `codebase/` (this map)
- Generated: No (authored records)
- Committed: Yes

**`aarch64/lib/*.dtb`, `x86_64/lib/q35-mcfg-moved.bin`:**
- Purpose: committed firmware blobs the boot consumes (QEMU-supplied DTBs regenerated by the procedure in `aarch64/lib/virt-gicv2.dts`'s header; qemu 11.1.2's own guest MCFG table as dumped live, passed with `-acpitable` by the `q35lowmcfg` profile (`x86_64/lib/config_q35lowmcfg.toml:60`))
- Generated: Yes (externally)
- Committed: Yes

---

## Update 2026-12-21 — launch base and Phase 14 layout

New or moved paths since the 2026-11-30 map:

- `nix/launch/`: `image.nix` (`r9Image`), `venue.nix`, `plan.nix`, `vm.nix`,
  `r9-vm.sh`, `prelude.expect`; multi-guest orchestration/L2 transports,
  paqfs install initrd/two-stage boots, sparse/transitional/in-place data
  disks, `rootInPlace` and audio-backend selection (LB-4 Steps 4/5/7 and the
  desktop-launcher work).
- `gates/nix/`: declarative gate configurations (node modules and host-side
  venue files), including `desktop.nix`, `desktop-{a64,x64}.nix`,
  `desktop-x64-release.nix`, their nodes and `gfx05-{a64,x64}.nix`,
  `installer-{a64,x64}.nix` + `installer-target-*`, `fossil-root-*`,
  `r9pkgs-switch-*`, `smoke-*`, `net-smoke-a64`, `net-x64-node`,
  `smp-stress-*`, `std-*`, `std-suite-*`, `sd-*`, `venti-scale-x64`,
  `mesh-*`, `boot-r9-x64`, `churn-r9-x64`, `large-memory-r9-x64`,
  `soak-r9-net-x64`, `stress-r9-net-x64`. Flake `boot-r9-*` apps are
  `mkVmApp` aliases, `mkSmokeX64App`, or `r9-vm` shell wrappers (38 of 61
  attrs at the LB-4 close); the remaining 23 legacy script apps and the
  retired-script list are in `docs/r9-x64-gate-venues.md`.
- `gates/<arch>/*.tail`: series tails used by `prelude.expect` (for example
  `desktop-a64.tail`, `desktop-x64.tail`, `desktop-x64-release.tail`,
  `gfx05-{a64,x64}.tail`, `smoke-x64-{chain,cpu}.tail`, `installer-*`,
  `mesh/*.tail`). Drivers not yet moved remain `gates/<arch>/*.expect`.
- `xtask/manifests/{arm64,amd64}/desktop-base.toml` and `install.toml`,
  `xtask/fixtures/desktop/` and `xtask/fixtures/root/`: desktop base tree,
  installer media manifests/rc fixtures, desktop fixtures and launch-base
  bootstrap/termrc/cpurc. The legacy paqfs desktop manifests
  (`xtask/manifests/arm64/{desktop,desktop-evidence}.toml`) and their
  evidence fixtures were retired at S-C; the desktop package set is declared
  in `gates/nix/desktop.nix`, and `gfx05`/install work uses the config option
  or installer manifests as applicable.
- `sys/src/lib/r9-venus/` (Venus stream protocol, ringless client, transport),
  `sys/src/libstd_r9/examples/gfx05/` (GFX-05 program),
  `sys/src/libstd_r9/examples/netmgr/` (2026-12-21),
  `sys/src/lib/r9-desktop-config/` and `nix/modules/r9/desktop-apps.nix`;
  other desktop examples (`rio`, `acme`, `sam`, `guitools`, `games`,
  `factotum`, `r9-rebuild`, `cpusrv`, `plumber`, …).
- `gates/gpu/`: `gpu-smoke.sh`, `desktop-smoke-x64.sh`, `README.md`,
  `venus-oracle/`; `nix/qemu-virgl.nix` plus
  `nix/qemu-virgl-{cocoa-gl-listener,darwin-no-map-fixed}.patch` and
  `nix/virglrenderer-macos-venus-inprocess.patch` on Darwin;
  `nix/gates/desktop-root-evidence.sh` (launch-base roots through the
  `r9-vm` plan; `desktop-evidence.sh` retired at S-C).
- `docs/r9-desktop-convergence-plan.md`, `docs/r9-x64-gate-venues.md` and
  `.planning/phases/14-guide-phase-7-graphics/14-02-{PLAN,SUMMARY}.md` record
  the convergence work.

---

*Structure analysis: 2026-11-30; launch-base and Phase 14 update: 2026-12-21*
