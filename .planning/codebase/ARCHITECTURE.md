---
last_mapped_commit: 9f8125c69f8fef08a37dc56486e0047fbf19e024
last_mapped_at: 2026-11-30
---
<!-- refreshed: 2026-11-30 -->
# Architecture

**Analysis Date:** 2026-11-30

## System Overview

r9 is a Rust workspace holding a Plan 9–shaped operating-system kernel that
boots Harvey's C userland (and r9-built Rust programs) under QEMU. Three
architecture crates each build a freestanding kernel binary on top of one
machine-independent kernel crate (`port`), which in turn is the only kernel
crate allowed to link the `crypto` and `ds` foundation crates. A host-side
task runner (`xtask`) compiles kernels from per-profile TOML, assembles boot
images, and drives expect-based boot gates; a Nix flake packages kernels and
exposes the gates as apps. `sys/src/libstd_r9` overlays upstream Rust `std`
so ordinary `std` programs run as static ELF64 (until plan 09-18, as Plan 9 `a.out`).

```text
┌───────────────────────────────────────────────────────────────────────────────┐
│  HOST TOOLCHAIN (std, runs on the build host)                                │
│  xtask/            build · cfg emission · image assembler · gates · lint    │
│  `xtask/src/main.rs`   `xtask/src/config.rs`   `xtask/src/image.rs`          │
│  `xtask/src/gate.rs`   `xtask/src/lintcontract.rs`   `xtask/src/std_*.rs`    │
│  flake.nix · nix/gates/*.sh · gates/{x86_64,aarch64}/*.expect · .github/     │
└───────────────┬───────────────────────────────────────────────┬───────────────┘
                │ cargo xtask build/test/clippy/image/gate       │ nix run .#boot-r9-*
                ▼                                               ▼
┌───────────────────────────────────────────────────────────────────────────────┐
│  ARCHITECTURE CRATES (one kernel binary each; `#![no_std]`, own `main.rs`)     │
│  x86_64/ (q35)         │ aarch64/ (virt, raspi3b/4b) │ riscv64/ (virt, nezha)  │
│  `x86_64/src/`         │ `aarch64/src/`               │ `riscv64/src/`         │
│  l.S · trap.rs · proc.rs│ l.S · trap.rs/S · proc.rs   │ l.S · main.rs (stub)   │
│  syscall.rs · exec.rs  │ syscall.rs · exec.rs · fault │                        │
│  fault.rs · usermem.rs │ usermem.rs · vm.rs · smp.rs  │                        │
│  platform/q35/         │ platform/{virt,raspi3b,raspi4b}/│ platform/{virt,nezha}/│
└───────────────┬───────────────────────────────────────────────────────────────┘
                │ depend on (the ONLY kernel-side edge into port)
                ▼
┌───────────────────────────────────────────────────────────────────────────────┐
│  PORTABLE KERNEL (`port/src/lib.rs`) — machine-independent, no arch deps       │
│  devices: devcons devenv devproc devpipe devdup devsrv devmnt devroot         │
│           devether devip/ devcap devssl aead_loop                              │
│  namespace: namec.rs pgrp.rs fdgrp.rs dat.rs(Chan)                             │
│  kernel core: smp.rs sched.rs mcslock.rs palloc.rs pagecache.rs proclog.rs    │
│               framestore.rs allocator.rs globalalloc.rs rfork.rs rendez.rs    │
│  9P2000.aead: chan/ fid.rs                                                     │
└───────────────┬───────────────────────────────────────────────┬───────────────┘
                │ the only kernel crate that links them (lint R4)│
                ▼                                               ▼
┌──────────────────────────────────────┐  ┌─────────────────────────────────────┐
│  ds/  data structures (no_std)        │  │  crypto/  9P2000.aead primitives     │
│  tpht/ roaring.rs slab.rs setops*.rs  │  │  kdf.rs key.rs mac.rs page.rs        │
│  `ds/src/lib.rs`                      │  │  session.rs  `crypto/src/lib.rs`     │
└──────────────────────────────────────┘  └─────────────────────────────────────┘

┌───────────────────────────────────────────────────────────────────────────────┐
│  USERLAND (what the kernel boots)                                               │
│  Harvey C userland (external flake input `github:requaos/harvey`, read-only    │
│    store tree; staged by `xtask/manifests/{amd64,arm64}/*.toml`)               │
│  r9-built Rust programs: `sys/src/libstd_r9/` (std overlay) → the ELF64 as     │
│    linked (`target/std/<arch>/<name>.elf`) → chain image member                │
└───────────────────────────────────────────────────────────────────────────────┘
```

## Component Responsibilities

| Component | Responsibility | File |
|-----------|----------------|------|
| Workspace manifest | Members, workspace lints (`undocumented_unsafe_blocks = deny`), the `check-cfg` list of every cfg xtask can emit, `panic = "abort"` profiles | `Cargo.toml` |
| x86_64 kernel | q35 boot (`l.S`), long-mode bring-up, `Mach`/GDT/IDT/TSS, SYSCALL/SYSRET, LAPIC/IOAPIC/HPET-less timer, RTC, direct map, AP startup, process/exec/fault/pager, syscall table | `x86_64/src/main.rs`, `x86_64/src/l.S`, `x86_64/src/trap.rs`, `x86_64/src/proc.rs`, `x86_64/src/syscall.rs`, `x86_64/src/platform/q35/` |
| aarch64 kernel | ELF boot (`l.S`), EL2→EL1, pre-MMU page tables, GICv2/v3, generic timer, PL011, PSCI secondaries, process/exec/fault/pager, syscall table | `aarch64/src/main.rs`, `aarch64/src/l.S`, `aarch64/src/trap.rs`, `aarch64/src/trap.S`, `aarch64/src/proc.rs`, `aarch64/src/syscall.rs`, `aarch64/src/platform/virt/` |
| riscv64 kernel | Bring-up stub: parses the DTB, prints the banner, shuts down through SBI | `riscv64/src/main.rs`, `riscv64/src/sbi.rs` |
| Portable kernel | Every machine-independent subsystem: devices, namespace, 9P client, locks, SMP core, run queues, frame pools, page cache, mapping log, heap | `port/src/lib.rs` (the module list, each with `#[forbid(unsafe_code)]` except the named floors) |
| Data structures | Succinct TPHT (flattened/chained/growing), Roaring bitmap, seqlock slab, `ClientSet`, SIMD set kernels | `ds/src/lib.rs`, `ds/src/tpht/`, `ds/src/roaring.rs`, `ds/src/slab.rs` |
| Crypto | HMAC/HKDF-SHA256, ChaCha20, keyed BLAKE3, session/key hierarchy for `9P2000.aead`; wraps pinned upstream crates behind r9's own types | `crypto/src/lib.rs`, `crypto/src/session.rs`, `crypto/src/key.rs` |
| Task runner | Subcommands `build/expand/kasm/dist/test/clippy/check/qemu/boot-test/ureg-check/rfork-header/miri/test-9p/initrd/image/gate/clean/std/symbolize`; TOML → `--cfg` emission; image assembler; gate controller; lint contract | `xtask/src/main.rs`, `xtask/src/config.rs`, `xtask/src/image.rs`, `xtask/src/gate.rs`, `xtask/src/lintcontract.rs` |
| std overlay | r9 backends placed path-for-path over upstream `std`; target spec; link layout; the ELF64 as linked | `sys/src/libstd_r9/overlay/`, `sys/src/libstd_r9/targets/`, `sys/src/libstd_r9/ld/`, `xtask/src/std_overlay.rs`, `xtask/src/std_build.rs`, `xtask/src/symbolize.rs` |
| Supply + packaging | Kernel packages, Harvey trees, ISO builder, gate apps, devshell | `flake.nix`, `nix/harvey/`, `nix/gates/` |
| Gates | Expect drivers asserting ordered boot markers over the serial console | `gates/x86_64/*.expect`, `gates/aarch64/*.expect` |

## Pattern Overview

**Overall:** Layered kernel with a strict dependency fan-in — arch crates → `port` → {`ds`, `crypto`} — and inversion of every arch-specific dependency through function-pointer hooks registered once at boot.

**Key Characteristics:**
- **One portable kernel, three thin arch crates.** `port` holds all devices and kernel-core policy; an arch crate supplies boot, trap/syscall entry, page tables, the process table, and drivers. `port` never imports an arch crate.
- **Dependency inversion by publish-once hooks.** Because `port` cannot see the arch process table, each device that needs "the calling process" receives a hook struct (`PipeHooks`, `ProcHooks`, `ConsHooks`, `DevipHooks`, `DupHooks`, …) set exactly once in the arch `exec_prologue`; the SMP core receives a `SmpArch` vtable via `port::smp::register_arch`.
- **Hand-built device registry + free-function device idiom.** Each device is a module exposing `attach/walk/open/read/write/stat/close` free functions over `port::dat::Chan`; `namec::registry_attach` maps `'#' + rune` to an attach function and `Chan.dev` (a `DEV_*` index) selects the per-op dispatch. The `Dev` trait in `dat.rs` is an unimplemented skeleton — do not implement it.
- **Config-as-data profiles.** `<arch>/lib/config_<name>.toml` drives everything: `platform = "q35"` → `--cfg platform="q35"`, `dev = ["exec", "bootchain"]` → `--cfg dev_exec --cfg dev_bootchain`, `[qemu]` → QEMU argv, `[dist]` → boot-image format, `[link]` → linker script and load address.
- **Loud-by-absence.** Every boot fact prints one console line; gates assert presence, and the kernel never silently degrades: unimplemented syscalls print `syscall N unimplemented (pid …)` and return −1; missing firmware data prints a named line or panics.
- **`unsafe` is lint-fenced per module.** Every non-floor module carries `#[forbid(unsafe_code)]`; each remaining `unsafe` carries a `// SAFETY:` comment enforced by `undocumented_unsafe_blocks = "deny"`.
- **Locks carry ranks.** Every lock in the kernel has a `LockRank`; a CPU takes locks only in strictly increasing rank order, asserted in debug builds and compiled out in release.
- **User-memory access has one door.** Every user VA crosses into kernel code through `usermem` (`UserSlice`/`UserSliceMut`/`UserPtr`/`UserString`), which validates segment membership and (by default) forces residency before any dereference.

## Layers

**Host toolchain (`xtask/`):**
- Purpose: compile kernels per profile, run host tests and clippy legs, assemble paqfs images from manifests, run gates, enforce the static lint contract, build std programs.
- Location: `xtask/src/` (lib + `xtask/src/main.rs` bin + `xtask/src/bin/r9-netdev-args.rs` bin)
- Contains: clap subcommands; `Configuration` serde types; step structs (`BuildStep`, `TestStep`, `ClippyStep`, `BootTestStep`, `ImageStep`, `GateStep`, `StdStep`, …); the image assembler and manifests (`xtask/manifests/`).
- Depends on: cargo/rustc, QEMU, `llvm-objcopy`, the Harvey tree resolver (`xtask/src/harvey.rs`, env `R9_HARVEY_DIR[_ARM64|_AMD64]`).
- Used by: developers, `flake.nix` packages/apps, `.github/workflows/{xtask,gates}.yml`.

**Architecture crates (`x86_64/`, `aarch64/`, `riscv64/`):**
- Purpose: everything the portable kernel cannot do — boot assembly, descriptor/vector setup, trap entry/exit, page-table management, per-CPU state, the process table and scheduler loop, the image loaders (Plan 9's `a.out`, and a static ELF64 since plan 09-18), the demand pager, the syscall table and handlers, platform drivers.
- Location: `<arch>/src/` with `<arch>/src/platform/<board>/` for drivers, `<arch>/lib/` for linker script, profile TOMLs, DTB/DTS blobs, GRUB config.
- Contains: `main.rs` (entry + exec bootstrap + hook registration), `l.S`, `trap.rs`/`trap.S`, `proc.rs`, `syscall.rs`, `exec.rs`, `fault.rs`, `usermem.rs`, `smp.rs`, `fpu.rs`, `vm.rs`/`directmap.rs`/`seg.rs`, `pagealloc.rs`, `kstack.rs`, `maplog.rs`, `attach.rs`.
- Depends on: `port` only (plus small arch crates: `aarch64-cpu`, `x86`, `bitstruct`, `zerocopy`, `sbi-rt`).
- Used by: the loader (GRUB/qemu `-kernel`) and `xtask`/flake package derivations.

**Portable kernel (`port/`):**
- Purpose: devices, namespace resolution, 9P client, synchronization primitives, SMP coordination, scheduler queues, physical-frame pools, page cache, heap.
- Location: `port/src/`
- Contains: `dev*.rs` devices, `namec.rs`, `pgrp.rs`, `fdgrp.rs`, `dat.rs`, `devmnt.rs` + `chan/`, `fid.rs`, `aead_loop.rs`, `mcslock.rs`, `smp.rs`, `sched.rs`, `palloc.rs`, `pagecache.rs`, `proclog.rs`, `framestore.rs`, `allocator.rs`, `globalalloc.rs`, `paqfs.rs`, `fdt.rs`, `virtio.rs`, `netif.rs`, `rfork.rs`, `rendez.rs`, `mem.rs`, `image.rs`, `elf.rs`.
- Depends on: `ds`, `crypto`, `smoltcp`, `miniz_oxide`, `bitflags`.
- Used by: the three arch crates.

**Foundations (`ds/`, `crypto/`):**
- Purpose: audited, host-testable data structures and cryptographic primitives with no kernel knowledge.
- Location: `ds/src/`, `crypto/src/`
- Contains: `ds/src/tpht/{flattened,chained,growing,store,measure,feistel}.rs`, `ds/src/roaring.rs`, `ds/src/slab.rs`, `ds/src/setops.rs`, `ds/src/setops_simd.rs`, `ds/src/clientset.rs`; `crypto/src/{kdf,key,mac,page,session}.rs`.
- Depends on: pinned crates.io crates (`sha2`, `hmac`, `hkdf`, `chacha20`, `blake3`, `zeroize`); `ds` dev-depends on `roaring` as a test oracle.
- Used by: `port` only (lint R4). Arch crates reach `ds` through the re-export modules `port::setops` and `port::tpht`.

**Userland (`sys/`):**
- Purpose: let a `fn main` program using ordinary `std` run on r9 as a static ELF64 (plan 09-18; before it a Plan 9 `a.out`).
- Location: `sys/src/libstd_r9/` (overlay, target, link script, examples); `sys/include/rfork.h` (generated from `port/src/rfork.rs` by `cargo xtask rfork-header`).
- Depends on: the pinned toolchain's `rust-src`, `cargo -Zbuild-std`, the kernel's ELF64 loader (`port/src/elf.rs`, `port/src/image.rs`).
- Used by: `cargo xtask std`, the chain image manifest's `source = "rust"` entries.

## Data Flow

### Primary Request Path (a syscall, x86_64; aarch64 is the same shape with `svc`/`eret`)

1. User executes `SYSCALL`; the CPU lands in the `syscallentry` stub (`x86_64/src/trap.rs:543`), which builds a `Ureg` (`x86_64/src/dat.rs:44`) on the proc's kernel stack and calls `crate::syscall::entry(number, frame)` (`x86_64/src/trap.rs:697`).
2. `syscall::entry` → `dispatch` fetches the current proc guard (`proc::current()`) and calls `dispatch_proc` (`x86_64/src/syscall.rs:191`, `:228`), which indexes `DISPATCH[n]` — Harvey `sys.h` numbers 0–54 as `Option<fn(&mut Ureg, &mut Proc) -> u64>` (`x86_64/src/syscall.rs:144`). A `None` slot prints the loud-unimplemented line and returns −1.
3. The handler reads its arguments with `sargs` (`x86_64/src/syscall.rs:278`): the arg block at `SP+8` is validated through `UserSlice::validated_only` (`x86_64/src/usermem.rs`), and int/`long`-width slots are masked to 32 bits.
4. `sys_open` (`x86_64/src/syscall.rs:643`) copies the path (`UserString::copy_from`, bounded by `port::namec::PATHMAX`) and calls `port::namec::namec(&path, slash, dot, &proc.pgrp, NamecMode::Open)` (`port/src/namec.rs:197`), which walks from `slash`/`dot`, consults the proc's mount table per directory (`port/src/pgrp.rs`), crosses mounts, and falls through unions.
5. `namec::open_chan` dispatches to the device by `Chan.dev` (`port/src/dat.rs:105`). `DEV_ROOT` → `devroot` over paqfs; `DEV_MNT` → `devmnt` builds a `Topen` 9P message (`port/src/devmnt.rs`, codec in `port/src/chan/`), writes it through the session's pipe chan (`devpipe`), and blocks the caller via the injected `PipeHooks::block` until the userspace 9P server replies.
6. The opened `Chan` is installed in the lowest free fd slot (`proc.fd_install_lowest`); the handler returns the fd, `dispatch_proc` writes it to `frame.ax` (`x86_64/src/syscall.rs:253`).
7. Back in `syscall::entry`, `deliver_notes(frame)` pushes any pending note onto the user stack; `trap_return` (`x86_64/src/trap.rs:727`) `iretq`s into ring 3. The aarch64 path: `trap.S` vector → `trap_unsafe` (`aarch64/src/trap.rs:394`) → `trap()` (`:639`) → `SyncRoute::Syscall` → `syscall::dispatch` (`aarch64/src/syscall.rs:201`), result in `frame.x0`, return through the shared `trap_return` label (`aarch64/src/trap.S:192`).

### Page Fault (demand paging / eviction)

1. Ring-3 fault → `#PF` stub → `proc::fault::user_fault(trap_frame, cr2)` (`x86_64/src/trap.rs:883`; the module is `x86_64/src/fault.rs`, mounted as `proc::fault` at `x86_64/src/proc.rs:102`). aarch64: EC 0x20/0x24 → `fault::user_fault(frame, esr, far)` (`aarch64/src/trap.rs:683`, `aarch64/src/fault.rs`).
2. The handler looks the VA up in the proc's mapping log (`port/src/proclog.rs`, a `ProcLog` on a growing TPHT in frames) and, for image pages, in the page cache (`port/src/pagecache.rs`, `PageCache<F>` keyed by `(image_id, page_idx)`).
3. On a miss it takes a clean frame from `palloc::alloc_clean` (`port/src/palloc.rs`), fills it from the proc's `ByteSource` (paqfs bytes or the `devmnt`-staged buffer), installs the leaf PTE, and publishes the mapping record last.
4. Under pressure `alloc_clean` drops the `PAGE_ALLOC` lock and calls the arch evictor (`proc::evict_user_frame`, `x86_64/src/proc.rs:844`), which clears leaves through `PageCache::evict_one`, requests a TLB shootdown (`port::smp::request_shootdown`), and returns frames to the pool.

### Timer Tick and Scheduling

1. Timer IRQ → `dispatch_irq` (`x86_64/src/trap.rs:982`; aarch64 `aarch64/src/trap.rs:420`) → `platform::timer::tick` → `proc::preempt(user_interrupted)` (`x86_64/src/trap.rs:1023`).
2. `preempt` acts only if the IRQ interrupted ring 3; `reschedule()` stashes the live frame into the current proc, marks it Ready, enqueues it, and picks the next pid through `RunQueues::pop_or_steal` (`port/src/sched.rs`), which never holds two `RunQueue` locks and `try_lock`s victims.
3. An `enqueue` that finds an idle CPU returns its id; the arch sends the reschedule IPI (`RESCHED_VECTOR 0xF1`, `x86_64/src/smp.rs:55`; `SGI_RESCHED`, `aarch64/src/smp.rs:440`). The idle loop (`trap::idle_wait`: `sti;hlt;cli` / `wfi`) wakes and enters `sched_loop`.

### Boot Flow (exec profiles)

**aarch64 virt:** `l.S start` (EL2→EL1, early PL011, page tables + MMU, stack, BSS) → `main9(dtb_va)` (`aarch64/src/main.rs:143`) → `smp::init_bsp` + `register_port_smp` → `trap::init` → two-pass DTB parse (`port::fdt`) → `pagealloc::init_page_allocator` → `devcons::init` → banner → initrd mapped at `KZERO+PA` and proven with `port::paqfs` → GIC, timer, PL011 RX armed (→ `virtio-net` under `dev_ether`) → `exec_bootstrap` (`:682`) → `exec_prologue_with_bootargs` (`:874`: hook registrations, `#c/bintime` selftest, ROOT env seed, `devroot::mount_initrd`) → `exec::exec_into` pid 1 → `vm::switch` to the proc's TTBR0 → `activate_first` → `start_secondaries_and_self_check` (`:582`) → `trap::trap_return`.

**x86_64 q35:** GRUB → `l.S start` (mb2 header; 32-bit code stashes the mb2 info and boot module into `.bss`, `warp64` enters long mode) → `main(mach, mbdata)` (`x86_64/src/main.rs:157`) → IDT/GDT/TSS + `arm_syscall_entry` → `register_port_smp` → two-pass mb2 parse (`platform/q35/mb2.rs`) → `pagealloc::init_page_allocator` → `devcons::init` → banner → heap growth (`allocator::heap_grows_from_the_page_allocator`) → `fpu::init_bsp` → entropy hooks → LAPIC, timer, RTC, IOAPIC (→ `bind_virtio_net` under `dev_ether`) → FPU/SIMD selftests → `exec_bootstrap` (`:953`) → `exec_prologue` (`:754`) → … → `switch_cr3` → `activate_first` → `start_aps_and_self_check` (`:552`) → `trap::trap_return`. APs enter `ap_main` (`:589`) from `ap_trampoline.S`.

### Image Assembly and Gate Flow

1. `cargo xtask image --arch x86-64 --image chain` parses `xtask/manifests/amd64/chain.toml`, resolves each member against the Harvey tree by sha256, runs `cargo xtask std` for `source = "rust"` entries, and bakes `target/images/x86_64/chain.paq` with the host `mkpaqfs` (`R9_MKPAQFS`).
2. A flake app (e.g. `boot-r9-std-x64`, `flake.nix`) runs `nix/gates/std-r9-x64.sh`: assemble image → compose ISO with `r9-iso-builder` → `expect gates/x86_64/std-r9.expect`.
3. The expect driver spawns QEMU with a fresh serial capture, types commands, and asserts ordered marker presence; it exits non-zero naming the failed stage. CI jobs in `.github/workflows/gates.yml` run each app under TCG.

**State Management:**
- **Global state is publish-once.** Boot facts (ACPI, the DTB address, driver discovery), hook tables and the root env group are written once before any interrupt or second CPU can observe them (`SyncUnsafeCell`/`OnceStatic`/`Lock<Option<Hooks>>` with a one-time `set_*`).
- **`static mut` does not exist.** Shared mutability goes through `AtomicPtr`, `SyncUnsafeCell`, `IrqSpinLock<T>`, `MCSLock`, or `BusyCell` (`port/src/mcslock.rs`).
- **Per-process state** lives in the arch `Proc` (`x86_64/src/proc.rs:1532`) inside the fixed `PROC_TABLE` (`:2343`), holding `Arc<Lock<Pgrp>>`, `Arc<Lock<FdGroup<MAX_FDS>>>`, `Arc<Lock<EnvGroup>>`, the mapping log, segments, note queue and `ByteBacking`.
- **Port ↔ arch boundary values** that must agree are single-sourced: `port::MAX_WAITERS = 512` mirrors the arch `MAX_PROCS`; `port::rfork` constants are generated into `sys/include/rfork.h`.

## Key Abstractions

**`Chan` — the kernel channel (`port/src/dat.rs:105`):**
- Purpose: an open-file handle bound to a device; the unit every device op takes.
- Pattern: a plain struct with `dev: usize` (the `DEV_*` index), `qid`, `mode`, `offset`, `devno`, and private `Option<Arc<…>>` slots per device family (`pipe`, `mnt` + `mnt_fid`, `rclose`). `Chan::dup` is a value copy that bumps per-device open counts; `Chan::op_clone` is the transient op-reference that shares `Arc`s without counting.
- Examples: `port/src/devpipe.rs`, `port/src/devmnt.rs`, `port/src/namec.rs`.

**Device module — the free-function idiom:**
- Purpose: one file per device, exposing `attach() -> Chan`, `walk(&Chan, &[u8]) -> Result<Chan>`, `open(&Chan, u32) -> Result<Chan>`, `read(&mut Chan, &mut [u8], u64) -> Result<u64>`, `write(...)`, `stat(...)`, `close(...)`.
- Pattern: statics behind `Lock`/`IrqSpinLock` at `LockRank::DevTop`; arch needs injected as a `*Hooks` struct published by a `set_hooks`/`set_*_hook` function; errors are `&'static str` prefixed with the device name.
- Examples: `port/src/devcons.rs:1049` (`ConsHooks`), `port/src/devpipe.rs:139` (`PipeHooks`), `port/src/devproc.rs:116` (`ProcHooks`), `port/src/devip/stack.rs:119` (`DevipHooks`).

**`SmpArch` — the per-CPU hook vtable (`port/src/smp.rs:67`):**
- Purpose: everything the portable SMP core needs from the arch: cpu id, online count, IRQ mask/restore, reschedule/shootdown IPIs, local TLB flush, ticks, `prepare_block`.
- Pattern: plain `fn` pointers in a `static`; `register_arch` publishes once (`:133`); before registration every hook is a safe single-CPU default, so `cargo test -p port` runs with no arch.
- Examples: `aarch64/src/smp.rs:571` (`register_port_smp`), `x86_64/src/smp.rs:448`.

**`LockRank` and the lock set (`port/src/smp.rs:265`, `port/src/mcslock.rs`):**
- Purpose: one documented rank per lock; strictly increasing acquisition order; deadlock becomes a named panic (debug) instead of a gate timeout.
- Pattern: `IrqSpinLock<T>` (masks IRQs, used in IRQ-reachable paths), `Lock<T>` (MCS, sleeps not permitted), `BusyCell` (try-enter, never spin — for paths that block across a wait, e.g. the 9P session), `OnceStatic<T>` (publish-once). Spin loops call `smp::poll_shootdown_if_pending` so an IRQ-masked spinner still services shootdown IPIs.

**`RunQueues<MAX_CPUS>` — per-CPU work-stealing queues (`port/src/sched.rs`):**
- Purpose: the portable ready set; one cache-line-aligned FIFO per CPU, steal from the back of a neighbour under `try_lock`, an idle bitmask consulted on enqueue to pick the resched-IPI target.

**`PageAlloc` pools + `PageCache<F>` + `ProcLog` — the memory trio:**
- Purpose: physical frames (`port/src/palloc.rs`: Roaring `dirty/clean/active/pinned` sets over frame numbers, High-Water Pager, evictor hook), shared image pages (`port/src/pagecache.rs`: growing TPHT in frames, reverse map, eviction selector), and per-proc mapping records (`port/src/proclog.rs`).
- Pattern: all three are generic over a `Frames` source the arch supplies (`FrameStore<F>`, `port/src/framestore.rs`) so no table ever comes from the fixed heap (lint R7).

**`Proc` and the process table (arch-owned):**
- Purpose: per-process kernel state; `PROC_TABLE: IrqSpinLock<ProcTable>` plus `RUN_QUEUES: RunQueues<64>`; access through `proc::current() -> Option<ProcGuard>`.
- Examples: `x86_64/src/proc.rs:1532`, `aarch64/src/proc.rs`.

**`ByteSource`/`ByteBacking` — exec's image bytes (arch-owned):**
- Purpose: the bytes a pager reads for an image page: paqfs (devroot) or an `Arc`-shared `devmnt::read_all` buffer.
- Examples: `x86_64/src/proc.rs:412`, `x86_64/src/syscall.rs:1362` (`exec_backing_for`).

**`Configuration` — the profile schema (`xtask/src/config.rs`):**
- Purpose: `<arch>/lib/config_<name>.toml` deserialized into `[build]`, `[link]`, `[config]` (`dev`, `platform`, …), `[qemu]` (+ `[qemu.netdev.*]`, `[qemu.initrd]`), `[dist]`.
- Pattern: a list under `[config].<section>` becomes `--cfg <section>_<item>`; every cfg name must be predeclared in `Cargo.toml`'s `unexpected_cfgs.check-cfg` before first code use.

## Entry Points

**aarch64 kernel — `main9`:**
- Location: `aarch64/src/main.rs:143` (`#[unsafe(no_mangle)] pub extern "C" fn main9(dtb_va: usize)`), reached from `aarch64/src/l.S:55` `start`.
- Triggers: qemu `-kernel <elf>` at EL1 (x0 = 0; the DTB is substituted at PA `0x40000000`) or the raspi boot stub.
- Responsibilities: bring up per-CPU state and traps, parse the DTB, seed the page allocator, bring up the console, arm the virt interrupt sources, then `exec_bootstrap` (never returns) or idle.

**aarch64 secondary — `secondary_main`:**
- Location: `aarch64/src/main.rs:611`, reached from `aarch64/src/l.S:204` `secondary_start` (PSCI `CPU_ON` target).
- Responsibilities: per-CPU GIC interface + timer, publish online, enter `proc::enter_sched_loop_from_boot`.

**x86_64 kernel — `main`:**
- Location: `x86_64/src/main.rs:157` (`pub extern "C" fn main(mach: &mut dat::Mach, mbdata: u64)`), reached from `x86_64/src/l.S:120` `start` → `warp64`.
- Triggers: GRUB (BIOS ISO or OVMF EFI) under the Multiboot2 protocol.
- Responsibilities: descriptor tables and SYSCALL MSRs, mb2 stash parse, page allocator, console, heap growth, interrupt controllers, FPU/SIMD selection, `exec_bootstrap` or idle loop.

**x86_64 AP — `ap_main`:**
- Location: `x86_64/src/main.rs:589`, reached from `x86_64/src/ap_trampoline.S`.
- Responsibilities: own GDT/IDT/TSS/MSRs/FPU/LAPIC, publish online, enter `proc::sched_loop`.

**riscv64 kernel — `main9`:**
- Location: `riscv64/src/main.rs:23`. Prints the banner and calls `sbi::shutdown()`. Compiled by the `build-riscv64` CI lane; no boot gate exercises it.

**Task runner — `xtask` `main`:**
- Location: `xtask/src/main.rs:89` (clap tree), dispatch at `:328`; alias `cargo xtask` from `.cargo/config.toml`.
- Triggers: developers, `flake.nix`, CI.
- Responsibilities: every build/test/gate/image/std operation; `lintcontract::check` runs before any cargo leg in `cargo xtask test`.

**User program — `_start`:**
- Location: `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/rt.rs`; syscalls in `…/pal/r9/raw.rs` (number in BP, args at SP+8, `SYSCALL`, result in AX).
- Triggers: the kernel's exec of an r9-built ELF64 (the image begins at its base on a page, `0x200000` on x86_64; until plan 09-18 an a.out whose text began at `0x200028`).

## Architectural Constraints

- **Threading/SMP:** two CPUs are the gate configuration (`smp = 2` in every exec profile); `port::smp::MAX_CPUS = 64`. Kernel code runs with IRQs masked; IRQs unmask only in idle (`idle_wait`) and at the return to user. Per-CPU state: `TPIDR_EL1 → PER_CPU[i]` on aarch64, `%gs:0 → Mach` on x86_64.
- **No FP/SIMD in the kernel** except inside `fpu::kernel_begin()` / `fpu::with_simd()` (`aarch64/src/fpu.rs`, `x86_64/src/fpu.rs`); user FP state is per process. `ds::setops` SIMD kernels are reached only through `port::setops` behind `register_simd_guard`.
- **Lock order is law:** take locks in strictly increasing `LockRank` (`port/src/smp.rs:242` table); never hold two equal-rank locks; `PAGE_ALLOC` (70) is dropped before the evictor; `Console` (100) acquires nothing.
- **No lock across a blocking RPC:** the pgrp lock is taken per mount consult and released before any device walk; `devmnt` uses `BusyCell`, never an MCS lock, around a blocking receive.
- **IRQ-context rules:** no IRQ handler takes the console lock or a device-top lock; RX bytes land in a lock-free ring and are drained in syscall context.
- **Publish-once ordering:** every boot cell (ACPI facts, hooks, env seed, devroot image, the first proc's claim) is live before `start_secondaries_and_self_check` / `start_aps_and_self_check` runs; a second `set_*` or `register_arch` call panics.
- **Dependency edges:** arch crates depend on `port` only; only `port` names `crypto`/`ds` in a `[dependencies]` table (lint R4, `xtask/src/lintcontract.rs`). `BoxedStore` appears only in `ds/src/tpht/store.rs` (R7).
- **`unsafe` floors:** `port` — `globalalloc`, `mcslock`, `devip_waker`, `framestore`; `ds` — `tpht/`, `setops_simd.rs`; `crypto` — none; arch crates — audited per `UNSAFE-AUDIT.md`. A new floor module needs a recorded owner decision.
- **cfg discipline:** every `--cfg` xtask emits is declared in `Cargo.toml` `check-cfg` before first code use; `riscv64` declares its own `platform` values.
- **Syscall surface = the measured set:** `DISPATCH` holds Harvey `sys.h` 0–54; implement exactly what a traced caller needs; keep unmeasured numbers `None` (loud).
- **Ureg/TrapFrame layouts are cross-repo ABI contracts:** `sizeof(Ureg)` 184 (amd64), 280 with a 288 stride (arm64); `cargo xtask ureg-check` parses Harvey's `ureg.h` and fails on drift; in-crate const asserts fail the build.
- **Mirrored constants:** `port::MAX_WAITERS` must track each arch's `MAX_PROCS` (512 default; 2048 under `dev_churn` on x86_64) in the same change.
- **Process rule:** edits under `port/src` require owner approval (show the diff first); `aarch64/`, `x86_64/`, `xtask/` do not (`.planning/STATE.md`, Standing Owner Rules).

## Anti-Patterns

### Holding the pgrp lock across a device walk or 9P RPC

**What happens:** `namec` takes `&Lock<Pgrp>`; a walk into a mounted tree is a `devmnt` RPC that blocks on a pipe read.
**Why it's wrong:** any 9P server sharing the pgrp (a `fork()` child without `RFNAMEG`) takes the same lock to serve the reply — deadlock.
**Do this instead:** snapshot the union chain under the lock (`pgrp::chain_snapshot`), drop the lock, then walk — as `port/src/namec.rs:197` does; never add a device call inside a `pgrp` guard.

### Taking a device-top or console lock from IRQ context

**What happens:** the PL011/16550 RX handler or the timer tick calls into `devcons` while an interrupted syscall holds the console lock.
**Why it's wrong:** the interruptee cannot run to release the lock; the handler spins forever.
**Do this instead:** push RX bytes into the lock-free ring in the IRQ handler and drain it in the reader's syscall context (`ConsHooks::drain_rx`, `port/src/devcons.rs`); keep tick-handler prints `cfg(not(dev_exec))`.

### Unmasking interrupts before the handlers exist

**What happens:** `sti`/`unmask_irq` before the LAPIC/GIC, timer and UART paths are armed.
**Why it's wrong:** the first delivery falls into the generic trap path — a dump and halt, not a diagnosable print.
**Do this instead:** arm every source inside the masked window, then unmask LAST (`x86_64/src/main.rs:302-373`, `aarch64/src/main.rs:392-458`); under `dev_exec` leave IRQs masked through the bootstrap and let the seeded frame's IF/PSR unmask at the ring-3 handoff.

### An arch crate naming `ds` or `crypto`, or a new `unsafe` under a `forbid` module

**What happens:** adding `ds = { path = "../ds" }` to `x86_64/Cargo.toml`, or an `unsafe` block in `port/src/devpipe.rs`.
**Why it's wrong:** breaks lint R4/R3 (`cargo xtask test` fails at `lintcontract::check` before any cargo leg) and defeats the audit's one-edge contract.
**Do this instead:** re-export the needed type through a safe module in `port/src/lib.rs` (the `setops`/`tpht` pattern); place unavoidable `unsafe` in a named floor module and mount it at the crate root with `#[path]` when it must sit beside a forbidden parent (`port/src/lib.rs:56`, `devip/waker.rs`).

### An MCS lock node on a per-process private kernel stack

**What happens:** a lock hand-off between two CPUs writes a `LockNode` that lives at a VA only one CPU's page table maps.
**Why it's wrong:** the other CPU cannot observe the link; the hand-off never completes.
**Do this instead:** allocate kernel stacks from the shared `kstack.rs` arena at the `KZERO` alias every page table carries (`x86_64/src/kstack.rs`, `aarch64/src/kstack.rs`), with a guard page below each.

### Reading a user pointer directly in a syscall handler

**What happens:** `&*(va as *const u8)` on an argument the caller supplied.
**Why it's wrong:** bypasses segment validation and residency; a cold page faults in kernel context and an out-of-segment VA reads kernel memory.
**Do this instead:** every user VA goes through `usermem`: `UserSlice::new`/`UserSliceMut::new` (validate + make resident), `UserPtr`, `UserString::copy_from` (bounded), or `validated_only` only where residency is structural (`sargs`, the NOTED window) (`x86_64/src/usermem.rs`, `aarch64/src/usermem.rs`).

### Compiling code only under one cfg with no CI lane

**What happens:** a module gated on a `dev_*` key that no CI build job's profile declares.
**Why it's wrong:** the code drifts uncompiled until a gate that needs it fails.
**Do this instead:** when a new cfg key or profile is added, add a `build-*` lane to `.github/workflows/xtask.yml` whose config carries that key (the `build-aarch64-virtchurn` pattern), and predeclare the cfg in `Cargo.toml`.

## Error Handling

**Strategy:** loud, named, never silent. Kernel fallibility is `port::Result<T> = Result<T, &'static str>` (`port/src/lib.rs:249`); device and namespace errors are static strings prefixed by their subsystem (`"namec: …"`, `"devroot: …"`, `"pipe full"`). Device-local tables are statics behind `Lock`/`IrqSpinLock`; nothing returns a swallowed error.

**Patterns:**
- Syscall handlers convert an `Err(msg)` into `proc.set_errstr(msg)` and return `−1` (`err()` at `x86_64/src/syscall.rs:295`); dynamic messages use `err_dyn` (lossy UTF-8, for formatted device errors).
- Unmeasured syscalls stay `None` in `DISPATCH` and print `syscall N unimplemented (pid P name)`.
- Firmware data (DTB, mb2, ACPI) is untrusted input: two-pass bounded parses (`header_totalsize` then the full slice), with the `Result` held until the console is live so a failure prints before halting.
- Boot-time misconfiguration panics with a named message (`panic!("devroot: mount: {err}")`); `runtime.rs` panic handlers print the message and loop (`x86_64/src/runtime.rs`); `#[alloc_error_handler]` reports the heap high-water.
- Protocol failures in `devmnt` (msize/tag/exact-consumption) are errstrs, never panics; the device is untrusted (virtio used-ring `id`/`len` validated before use).
- Debug builds turn lock-order violations into panics naming both locks and run a per-CPU progress watchdog (`port/src/smp.rs`, `rank_watch`).

## Cross-Cutting Concerns

**Logging:** `port::println!`/`port::print!` → `devcons::write_bytes` → the arch UART (PL011 / 16550 / miniuart). There is no log level; a boot fact is one line and a gate asserts it. Keep marker text stable — gates key on exact substrings — and never print from IRQ context on `dev_exec` builds.

**Validation:** `usermem` for every user VA; `port::fdt` and `platform/q35/mb2.rs`/`acpi.rs` for firmware structures with signature/length/checksum gates; `port::virtio.rs` validates the used ring; `paqfs` bounds-checks every offset and verifies adler32 per block; path and name arguments are bounded by `port::namec::PATHMAX` (16 KiB).

**Authentication/Security:** `devcap` (`#¤`, `cfg(dev_cap)`) for capabilities, `devssl` (`#D`) for `pushssl`, the `9P2000.aead` engine (`port/src/chan/`, `port/src/fid.rs`, `crypto/`) exercised by the boot-gated in-kernel loopback `aead_loop` (`aeadloop=1` token). Entropy: `x86_64/src/entropy.rs` (RDSEED/RDRAND/jitter) and the DTB `rng-seed` via `platform::devcons` on aarch64, published through `devcons::set_random_hooks`. Kernel attack surface policy: syscalls = the measured set; `UNSAFE-AUDIT.md` is the unsafe inventory; `docs/threat-model.md` the threat model.

---

## Update 2026-12-21 — launch base, desktop convergence and Phase 14

The sections above are the 2026-11-30 map. Material changes since:

- **Launch base (LB-1/LB-3).** `gates/nix/*.nix` are r9 Nix configurations (a
  node module plus a host-side venue); `nix/launch/image.nix` (`r9Image`)
  builds a Fossil root disk (`root.img`, `index.img`) from a configuration,
  base manifest, signed package index, store blobs and source trees.
  `nix/launch/{venue,plan,vm}.nix`, `nix/launch/r9-vm.sh` and
  `prelude.expect` compose the boot string, artifact and QEMU argv and drive a
  series tail (`gates/<arch>/*.tail`) with capture, panic, timeout and
  whole-capture checks plus a wall clock. At boot `/rc/bin/r9-bootstrap`
  (`init=`) runs `r9-rebuild install` when `/cfg/r9/current` is absent and then
  execs the architecture's `init`; `r9-rebuild boot-activate` is the resident
  supervisor at `/srv/r9-sup.ctl`, running `boot.preActivationCommands`,
  `system.activationScripts.<name>` (name order) and `boot.postBootCommands`
  hooks and units. See `docs/launch-base/README.md`. At the LB-4 close 38 of
  the 61 `boot-r9-*` attrs run on `r9-vm` (24 `mkVmApp`, 2 `mkSmokeX64App`,
  12 shell wrappers) and 23 remain legacy scripts with the blockers/paqfs
  exceptions recorded in `docs/r9-x64-gate-venues.md` ("LB-4 closing"); 26
  gate scripts and 9 expect drivers were retired.
- **Desktop configuration and gates.** One shared module
  `gates/nix/desktop.nix` with `desktop-a64-node.nix` and
  `desktop-x64-node.nix` (differing only in `system.arch` and
  `boot.kernelProfile`), and gate files `desktop-a64.nix` (HVF, 2D) and
  `desktop-x64.nix` (KVM, GL/Venus on a GTK GL window under Xvfb), booted by
  the `boot-r9-desktop` alias for both architectures after S-C retired the
  paqfs desktop path. `desktop-x64-release.nix` is the interactive release
  app (`boot-r9-desktop-x64`). Both desktop gates boot a Fossil root and
  install `gen-0001` on boot 1 (the release app uses a host-realized
  generation); all are manual/local only (D-32; no CI job). Evidence rules
  (Contract 6) and runs are in `docs/r9-desktop-convergence-plan.md`
  §9.2–§9.5. The desktop userland is r9's own Rust programs (40 packages/100
  catalog bins at S-C, including real Nerd Fonts); the desktop manifests
  resolve no Harvey tree.
- **GPU / Venus paths.** Modern virtio-gpu transport (`port/src/virtio.rs`)
  with Venus capset-4 decode (40-byte reply), hostmem BAR 4
  `RESOURCE_MAP_BLOB` aperture, host-mappable blob selftests, readback into the
  2D scanout, and T5's `x86_64/lib/config_q35desktop.toml` (virtio-input,
  host-mode scanout, live resize; both desktop kernels bind B8G8R8A8).
  `sys/src/lib/r9-venus` (`protocol`, `ringless`) and `gfx05` render, export
  and present a triangle through `#G` and devdraw's present protocol
  (`HostBlit::blit` returns rows into the destination image; `#G` ctl `blit`
  is the root draw). `gfx05-a64` runs on the release `virtdesktop` kernel
  after the readback image in `port/src/devgpu.rs` was heap-allocated
  (`68a39824`). `#G`/`#I` enforce Plan 9 owner/permission checks
  (`port/src/devperm.rs`) and bound-principal capabilities (`gpu`, etc.).
  `gates/gpu/venus-oracle` and flake check `venus-oracle` decode the Venus
  streams in `r9-venus`/`gfx05` tests.

---

*Architecture analysis: 2026-11-30; launch-base and Phase 14 update: 2026-12-21*
