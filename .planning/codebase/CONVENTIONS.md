---
last_mapped_commit: 9f8125c69f8fef08a37dc56486e0047fbf19e024
last_mapped_at: 2026-11-30
---
# Coding Conventions

**Analysis Date:** 2026-11-30

> Scope: the Rust workspace at the repo root (`Cargo.toml`: `aarch64`, `x86_64`,
> `riscv64`, `port`, `crypto`, `ds`, `xtask`), the `std` overlay under
> `sys/src/libstd_r9/`, the Nix gate scripts under `nix/gates/` and the expect
> drivers under `gates/`. Toolchain is pinned to `nightly-2026-01-30`, edition
> 2024 (`rust-toolchain.toml`, every `Cargo.toml`).

## Naming Patterns

**Files:**
- `snake_case`, one word where possible. Modules that port a 9k / Plan 9 source
  file keep the donor's name verbatim: `port/src/dat.rs` (dat.h),
  `port/src/namec.rs` (chan.c `namec`), `port/src/paqfs.rs`, `port/src/fdt.rs`,
  `aarch64/src/proc.rs`, `trap.rs`, `exec.rs`, `fault.rs`, `swtch.rs`,
  `usermem.rs`, `kstack.rs` (same names under `x86_64/src/`).
- Device drivers are `dev<name>.rs`, one file per `#X` device:
  `port/src/devcons.rs`, `devpipe.rs`, `devmnt.rs`, `devsrv.rs`, `devdup.rs`,
  `devenv.rs`, `devproc.rs`, `devroot.rs`, `devcap.rs`, `devssl.rs`,
  `devether.rs`, `devip.rs`. A device with sub-modules gets a directory beside
  the shell file (`port/src/devip.rs` + `port/src/devip/{arp,conv,ipifc,medium,netlog,phyadapt,proto,route,stack,waker}.rs`).
- Platform code lives in `<arch>/src/platform/<machine>/<peripheral>.rs`:
  `aarch64/src/platform/virt/{pl011,pci,rtc,timer,devcons,bootconf,churngate}.rs`
  and `gic/{gicv2,gicv3}.rs`; `x86_64/src/platform/q35/{lapic,ioapic,acpi,mb2,pci,rtc,timer,dmar,netgate,churngate}.rs`.
- Hand-written assembly is a lowercase `.S` file beside the Rust it serves:
  `aarch64/src/l.S`, `aarch64/src/trap.S`, `aarch64/src/swtch.S`,
  `x86_64/src/l.S`, `x86_64/src/ap_trampoline.S`.
- In-file unit tests: `#[cfg(test)] mod tests` at the end of the file. Tests that
  need `std`/`alloc` or an `unsafe` block the module's `#[forbid(unsafe_code)]`
  would reject live at the crate root as `port/src/<module>_tests.rs`
  (`allocator_tests.rs`, `virtio_tests.rs`, `devether_tests.rs`,
  `rx_chain_tests.rs`, `devip_tests.rs`, `namec_tests.rs`, `devcap_tests.rs`,
  `devssl_tests.rs`), registered in the `#[cfg(test)]` block of `port/src/lib.rs`.
- Integration tests: `port/tests/<subject>_test.rs` (or `aead_<subject>.rs` for
  the wire pins); `crypto/tests/<source>.rs` (`rfc8439.rs`, `rfc4231.rs`,
  `rfc5869.rs`, `blake3_vectors.rs`, `keys.rs`, `session.rs`);
  `xtask/tests/threat_model.rs`.
- Per-machine build configs: `<arch>/lib/config_<name>.toml` (the `--config`
  name), linker scripts `<arch>/lib/kernel.ld`, custom target specs `lib/<arch>-unknown-none-elf.json`.
- `xtask`: `xtask/src/main.rs` holds the clap block, the dispatch `match` and
  the `*Step` structs only; every larger piece of machinery is its own module
  (`xtask/src/gate.rs`, `lintcontract.rs`, `test9p.rs`, `miri.rs`, `rforkh.rs`,
  `config.rs`, `image.rs`, `harvey.rs`, `pcap.rs`, `uregcheck.rs`,
  `std_build.rs`, `std_overlay.rs`, `symbolize.rs`). A new subcommand follows
  that split (comment at `xtask/src/main.rs:31-34`).

**Functions:**
- `snake_case`. Device entry points are free functions named after the 9k
  verbs — `attach`, `walk`, `open`, `read`, `write`, `stat`, `close`, `wstat` —
  dispatched by `chan.dev` through `port/src/namec.rs`. Do NOT implement the
  `Dev` trait from `port/src/dat.rs` (its skeleton is non-constructible; every
  device header says so, e.g. `port/src/devpipe.rs:43-46`).
- Constructors are `pub const fn new(...)` wherever possible so statics need no
  lazy init: `Lock::new("name", data)`, `Lock::new_ranked("name", LockRank::X, data)`,
  `IrqSpinLock::new("name", LockRank::X, data)`, `LockNode::new()`
  (`port/src/mcslock.rs:31,206,221,401`).
- Arch-side injection uses once-only setters named `set_hooks(Hooks)` /
  `set_<thing>_hook(fn)`: `port/src/devpipe.rs:152` `set_hooks`,
  `port/src/devproc.rs:92,131` `set_post_hook`/`set_proc_hooks`,
  `port/src/devcons.rs:276-1395` (`set_pid_hook`, `set_clock_hook`,
  `set_user_hooks`, `set_cons_hooks`, `set_random_hooks`),
  `port/src/devip/stack.rs:132,148` `set_hooks`/`set_clock`,
  `port/src/devmnt.rs:410` `set_contention_hook`,
  `port/src/smp.rs:133` `register_arch`. A second registration is a boot bug
  and must `assert!` by name.
- Wire codecs are `to_wire(&self) -> [u8; N]` / `from_wire(&[u8; N]) -> Result<T>`
  (`port/src/fid.rs`). Pack field by field with `to_le_bytes()` +
  `copy_from_slice`; never `transmute` a wire layout (`port/src/lib.rs:98-101`).
- Pure, testable cores in xtask: `command_specs()`, `render()`, `check_leg_output()`,
  `resolve_toolchain(&dyn Fn(&str) -> Option<String>)` — no environment, no
  spawn inside them.

**Variables:**
- `snake_case` locals and fields. Statics are `SCREAMING_SNAKE_CASE`
  (`PROC_TABLE`, `CONS_RX`, `SHOOTDOWN_SEQ`, `HOOKS`, `NEXT_ID`).
- Plan 9 donor names are kept as-is even where they trip clippy: `KZERO`,
  `MAXMACH`, `OREAD`, `QTDIR`, `DMDIR`. The crate root carries
  `#![allow(clippy::upper_case_acronyms)]` for them (`port/src/lib.rs:1`,
  `aarch64/src/main.rs:1`, `x86_64/src/main.rs:6`).
- Lock names are short static strings used in diagnostics: `"cons"`,
  `"devpipe"`, `"fid_shard"`, `"heap_alloc"`, `"proc_table"` — the rank
  watchdog prints them, so name a lock after what it guards.

**Types:**
- `PascalCase`; Plan 9 donor type names are preserved: `Chan`, `Qid`, `Pgrp`,
  `Mnt`, `Proc`, `Mach`, `Tos`, `TrapFrame` (Harvey's `Ureg` layout).
- Guard newtypes replace `&'static mut` and raw derefs: `ProcGuard`,
  `RootTableGuard`, `VirtPage4KGuard`, `UserSlice`/`UserSliceMut`/`UserPtr`/`UserString`
  (`aarch64/src/usermem.rs`, `x86_64/src/usermem.rs`). Use them; do not add a
  new `&'static mut` accessor.
- Enums over booleans for kinds that appear on a wire or in a table:
  `LockRank`, `Dialect`, `VolatilityClass`, `ProcState`, `SegKind`,
  `KeyCapability` (typestate).
- Error enums are unit-variant and `#[derive(Debug, Clone, Copy, PartialEq, Eq)]`
  so tests can `assert_eq!(f(..), Err(Error::X))` (`crypto/src/lib.rs:30-41`).
- Hook structs are `#[derive(Clone, Copy)]` with plain `fn` pointers (never
  closures) so they can sit in a `static`: `PipeHooks`, `DevipHooks`,
  `EtherHooks`, `SmpArch` (`port/src/devpipe.rs:138-146`, `port/src/smp.rs`).

**Constants:**
- `SCREAMING_SNAKE_CASE`; device-table indices are `DEV_ROOT`, `DEV_CONS`,
  `DEV_PROC`, … (`port/src/dat.rs:22-46`); gate marker strings are `const
  *_MARKER: &str` (`xtask/src/main.rs:965-1336`); rfork flags are `RFNAMEG`…
  (`port/src/rfork.rs`).

## Code Style

**Formatting:**
- `rustfmt.toml`: `edition = "2024"`, `use_small_heuristics = "Max"`,
  `newline_style = "Unix"`. "Max" keeps short constructs on one line and
  splits long call chains one argument per line; let rustfmt decide. Run
  `cargo fmt` before committing — no CI job enforces it (no `fmt --check` in
  `.github/workflows/`).
- Prose comments are wrapped by hand at about 72 columns, not 100 (see any
  `//!` header in `port/src/*.rs`).
- Kernel profiles: `[profile.dev] opt-level = 1`, `panic = "abort"` in both
  profiles (`Cargo.toml:68-73`). The test harness is unaffected by `panic`.
- Unstable features are declared at the crate root only (`#![feature(allocator_api)]`,
  `#![feature(sync_unsafe_cell)]`, `#![feature(core_intrinsics)]`,
  `#![feature(alloc_error_handler)]`, `#![feature(fn_align)]`).
- `#![cfg_attr(not(any(test)), no_std)]` in `port`, `crypto`, `ds`; arch crates
  add `#![cfg_attr(not(test), no_main)]`. Host tests therefore get `std`.

**Linting:**
- Workspace lints (`Cargo.toml:25-66`), opted into per crate with
  `[lints] workspace = true`:
  - `clippy::undocumented_unsafe_blocks = "deny"` — every `unsafe` block/impl
    in an opted-in crate carries a `// SAFETY:` comment or the build fails.
  - `unexpected_cfgs = "warn"` with the exhaustive `check-cfg` list:
    `platform` ∈ {`virt`, `raspi3b`, `raspi4b`, `q35`} and `dev_panic`,
    `dev_exec`, `dev_bootchain`, `dev_ether`, `dev_ip`, `dev_cap`, `dev_churn`.
    **Predeclare rule:** a new cfg name is added to `Cargo.toml`'s `check-cfg`
    list BEFORE (or in the same commit as) its first use in a TOML config or
    code (`Cargo.toml:28-55`).
  - Opted in: `aarch64`, `x86_64`, `port`, `crypto`, `ds`. Not opted in:
    `riscv64` (never gate-compiled), `xtask`.
- Crate-level: `#![forbid(unsafe_op_in_unsafe_fn)]` everywhere (`port/src/lib.rs:6`,
  `ds/src/lib.rs:2`, both arch `main.rs`) — an `unsafe fn` body still needs an
  explicit `unsafe { }` block per operation, each with its own `// SAFETY:`.
- The static lint contract (`xtask/src/lintcontract.rs:1-38`, rules R1–R7)
  runs first in `cargo xtask test`: where `unsafe` may live (R2, R3), who may
  depend on `crypto`/`ds` (R4: only `port`), no `miri` component and no soft
  backend cfg in `.cargo/config.toml` (R5), the lint opt-ins (R6), and
  `BoxedStore` only in test code (R7).
- `cargo xtask clippy` must be run on the gated cfg legs too — the default
  leg does not compile `dev_*` code:
  `cargo xtask clippy --arch aarch64 --config virtshell` and
  `cargo xtask clippy --arch x86-64 --config q35cpu` (the CI lint job does both,
  `.github/workflows/xtask.yml:17-31`).

**cfg discipline:**
- Kernel features are custom cfgs that `xtask` emits from the config TOML's
  `dev = [...]` and `platform = "..."` keys (`xtask/src/config.rs`). Gate code
  with `#[cfg(dev_exec)]`, `#[cfg(all(dev_exec, dev_bootchain))]`,
  `#[cfg(platform = "virt")]`. Never add a Cargo `[features]` entry for these.
- Every cfg-gated region must be compiled by at least one CI lane; a config
  that no job builds is how drift hides (comments at
  `.github/workflows/xtask.yml:57-91`). A new config gets a build lane.
- Debug-only diagnostics use `#[cfg(debug_assertions)]`, never a custom cfg
  (`port/src/smp.rs:285-689`), so release builds carry no rank stack or watchdog.

## Unsafe Policy (the central convention)

The policy is stated identically in `Cargo.toml:5-24`,
`docs/r9_implementation_guide_for_agentic_developers_v3_0.md:51`,
`docs/plan_r9_architecture_code_compendium_v3_0.md` and `UNSAFE-AUDIT.md:37-53`;
the code's regression locks are the `#[forbid(unsafe_code)]` attributes.

| Crate | Lock | Where `unsafe` may live |
|---|---|---|
| `crypto/` | `#![forbid(unsafe_code)]` crate-wide (`crypto/src/lib.rs:2`) | nowhere (0 sites) |
| `ds/` | `#[forbid(unsafe_code)]` on every `pub mod` in `ds/src/lib.rs:28-39` | `ds/src/tpht/` (1 block, `flattened.rs` `deref_tiny`) and `ds/src/setops_simd.rs` (the reserved Roaring SIMD module); a third needs owner approval |
| `port/` | `#[forbid(unsafe_code)]` on every `pub mod` in `port/src/lib.rs:25-202` | the floor modules `globalalloc`, `mcslock`, `devip_waker` (file `port/src/devip/waker.rs`, mounted at the crate root via `#[path]` because a forbid reaches submodules), `framestore` (owner-approved 2026-11-28); a fifth needs owner approval |
| `aarch64/`, `x86_64/` | none; audited floor under the deny lint | hardware ABI only: `asm!`, link symbols, MMU/table writes, trap entry — encapsulated in guard newtypes or named floor files (`trap.rs`, `swtch.rs`, `vm.rs`, `pre_mmu/{vminit,util}.rs`, `io.rs`, `kmem.rs`, `fpu.rs`, `smp.rs`) |
| `riscv64/` | none, no lint opt-in | never compiled by the gates; out of the audit |
| `sys/src/libstd_r9/` | forbid on the other overlay files | floors `pal/r9/raw.rs` (syscall wrappers), `pal/r9/rt.rs` (entry), `sys/alloc/r9.rs` (`sys/src/libstd_r9/README.md:58-61`) |

**Rules:**
1. Every `unsafe { … }` block and `unsafe impl` carries a `// SAFETY:` comment
   on the lines immediately before it, stating the invariant that makes it
   sound — concrete, not "this is safe". Model examples: `aarch64/src/smp.rs:179-188`
   (per-CPU pointer provenance), `x86_64/src/seg.rs:257-260` (CPL-0 instruction,
   reads only `self`), `port/src/globalalloc.rs:50-53`, `port/src/mcslock.rs:197-203,238-245`.
2. Every `unsafe fn` and `unsafe trait` carries a `/// # Safety` section
   documenting the caller's contract (the lint does not check these; the audit
   doc counts them): `port/src/globalalloc.rs:46-49,76-78,110-112`,
   `port/src/framestore.rs:60-72`. Each impl of an unsafe trait answers the
   contract with its own `// SAFETY:`.
3. Any commit that adds, modifies or removes an `unsafe` site updates
   `UNSAFE-AUDIT.md` in the same commit (guide rule 3,
   `docs/r9_implementation_guide_for_agentic_developers_v3_0.md:56`), keeping
   the reconciliation table (`UNSAFE-AUDIT.md:55-69`) and the per-file
   inventory honest.
4. Never justify an `unsafe` block with "single CPU, IRQ-masked" — SMP-03
   removed that invariant (`.planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-PATTERNS.md:559`).
5. A new unsafe-holding module needs: owner approval, a `lintcontract.rs` rule
   update, a `UNSAFE-AUDIT.md` entry, and — if it must sit under a forbidden
   parent — a crate-root `#[path]` mount like `devip_waker`/`setops_simd`.
6. Kernel SIMD: never `#[target_feature(enable = …)]`. Vector instructions go
   in inline `asm!` executed only inside `fpu::with_simd()` /
   `kernel_begin()` with IRQs masked, never across a sleep or a switch
   (D-06; `05-PATTERNS.md:571-579`).
7. `asm!` exists only in the named floor modules (`UNSAFE-AUDIT.md:1013-1018`):
   `trap.rs`, `swtch.rs`, `vm.rs`, `pre_mmu/{vminit,util}.rs`, the boot
   `global_asm!` in `main.rs`.
8. `static mut` is not used for kernel state (the allocators moved to
   `SyncUnsafeCell` + ranked locks). The remaining `static mut` cells are the
   x86_64 boot-info stash written by `l.S` before Rust runs
   (`x86_64/src/main.rs:80-113`); do not add others.

## Import Organization

**Order** (rustfmt's default grouping; one blank line between groups):
1. `extern crate alloc;`
2. `core` / `alloc` / `std` imports
3. external crates (`smoltcp::…`, `bitflags::…`)
4. `crate::…` imports
5. in the arch crates: `port::…` (and `crypto::`/`ds::` only through `port`)

Model: `port/src/devpipe.rs:51-60`, `port/src/framestore.rs:35-41`,
`port/src/devip_tests.rs:42-66`. At an arch crate root the short form
`use proc::KZERO;` is used (`x86_64/src/main.rs:69`); deeper modules write
`crate::…`.

**Path Aliases:**
- No `[path]`/`mod.rs` barrel indirection except deliberate re-mounts:
  `#[path = "devip/waker.rs"] pub mod devip_waker;` (`port/src/lib.rs:56-57`)
  and `#[path = "../../port/src/rfork.rs"] mod flags;` in `xtask/src/rforkh.rs:15-17`
  (the one file compiled into two crates — it must use nothing outside `core`
  and no `crate::` path, `port/src/rfork.rs:13-15`).
- Cross-crate seams are inline re-export modules, never direct dependencies:
  `pub mod setops { pub use ds::setops::{…}; }` and `pub mod tpht { … }` in
  `port/src/lib.rs:156-185`; `pub use transport::{…}` in `port/src/chan.rs:44-47`.

## Error Handling

**Patterns:**
- `port::Result<T> = Result<T, &'static str>` (`port/src/lib.rs:249`). Every
  error string is static and prefixed with the module name and a colon:
  `"namec: …"`, `"devpipe: …"`, `"fid: …"`, `"devmnt: …"`, `"chan: …"`. Write a
  new one as `Err("<module>: <what>[ (<why>)]")`. The dev-trait boundary wraps
  the same string: `pub struct Error(pub &'static str)` (`port/src/dat.rs:13`).
- Typed enums where a caller branches on the failure: `crypto::Error`
  (`OutputTooLong`, `CounterOverflow`, `TagMismatch`, `BadTagLength`),
  `port::pagealloc::PageAllocError`, `port::fdt::ParseError`,
  `ds::tpht::TphtError`, `framestore::NoFrame`. Derive `Copy + PartialEq`.
- Propagate with `?`; adapt at the boundary with `.ok_or("module: …")`
  (`port/src/devpipe.rs:159-162`) or `map_err`.
- Never panic on user-reachable input: impossible lengths and counters are
  `Err`, because "a kernel caller must not be able to abort the system by
  asking for an impossible output length or stream position"
  (`crypto/src/lib.rs:27-29`). User faults on bad addresses are kills, not
  panics.
- Panic only for kernel bugs and violated invariants, with a message that
  names the subsystem: `assert!(guard.is_none(), "devpipe: hooks registered twice")`,
  `panic!("devroot: mount: {err}")`, `debug_assert!(returned, "kstack: slot
  {base_pa:#x} returned twice")`, `panic!("rank inversion …")`.
- `xtask` uses `pub type DynError = Box<dyn std::error::Error>; pub type
  Result<T> = Result<T, DynError>` (`xtask/src/lib.rs:36-37`). Every error
  carries a named prefix and the fix: `lint-contract:`, `test-9p:`,
  `rfork-header: … (run \`cargo xtask rfork-header\`)`, `miri:`, `GATE-FAIL
  <reason>`, `GATE-VENUE <reason>`. A failing leg returns at once so no
  status is masked (`xtask/src/test9p.rs:162-182`).
- Kernel `panic!` aborts (`panic = "abort"`); the `dev_panic` cfg carries the
  deliberate `brk #0` trigger the panic-profile boot gate asserts on.
- Gate scripts: exit 1 names the failed stage on stderr, exit 2 is a
  contract violation (missing env) — `gates/aarch64/smoke-r9.expect:66-69`.

## Locks and Concurrency (conventions with teeth)

- Every lock is a `Lock<T>` or `IrqSpinLock<T>` from `port/src/mcslock.rs`
  (MCS queue, stack `LockNode`). Acquisition idiom:
  `let node = LockNode::new(); let mut g = LOCK.lock(&node);` — the node is
  per acquisition; `try_lock(&node)` returns `Option<LockGuard>`.
- New locks carry a rank: `Lock::new_ranked("fid_shard", LockRank::FidShard, …)`
  / `IrqSpinLock::new("heap_alloc", LockRank::HeapAlloc, …)`. `Lock::new`
  (unranked) is only for callers not yet ranked by the SMP-03 migration
  (`port/src/mcslock.rs:217-221`).
- The single documented rank table is `LockRank` in `port/src/smp.rs:238-279`:
  `DevTop` 10, `DevMid` 12, `DevNetStack` 14, `PageCache` 20, `KernelVm` 25,
  `VmShared` 30, `FidShard` 40, `ProcTable` 50, `RunQueue` 60, `PageAlloc` 70,
  `HeapAlloc` 80, `NetIrq` 90, `Console` 100. A CPU takes locks only in
  strictly increasing rank; equal-rank nesting is a violation. Debug and gate
  builds panic naming both locks; release builds compile the checks out.
- Spin loops must service pending TLB shootdowns:
  `crate::smp::poll_shootdown_if_pending(); hint::spin_loop();`
  (`port/src/mcslock.rs:70-71`).
- IRQ-shared mutable statics are `IrqSpinLock`s; publish-once boot cells are
  `OnceStatic<T>` (mcslock floor) or a write-once `SyncUnsafeCell` that is
  never written again; blocking cross-RPC ownership uses `BusyCell`.
- Lost-wakeup seam: while holding the device lock call
  `crate::smp::prepare_block()`, then insert the waiter pid, drop the lock,
  and only then `block()` (`port/src/devpipe.rs:18-29`).
- A device lock that is never held across `block()` is a leaf and takes no
  rank; one that is, must be ranked below everything it may wait on.
- `MAX_WAITERS` in `port/src/lib.rs:263` mirrors the arch crates' `MAX_PROCS`
  (512) — bump both in the same change.

## Logging

**Framework:** `port::print!` / `port::println!` (`#[macro_export]` in
`port/src/devcons.rs:126-136`), serial console only. No logging crate, no
levels, no timestamps in the kernel.

**Patterns:**
- Lines are `<subsystem>: <message>`: `smp: cpu 1 online`,
  `fpu: format=xsaveopt avx2=on`, `churngate: DONE iterations=…`,
  `exec: entering ring 3 pc=0x…`, `#l0: virtio: 1000Mbps: …`,
  `process <pid> exited: "<msg>"`.
- Boot lines are load-bearing. `cargo xtask boot-test` matches marker
  constants (`xtask/src/main.rs:965-1336`) and the expect gates match regexes
  (`gates/aarch64/*.expect`, `gates/x86_64/*.expect`). Changing a marker
  string is a cross-file change: update the constant or regex and the stage
  count in the same commit, or the gate goes red by design.
- One line per boot decision; never per-tick or per-packet spam on the default
  boot (a gate asserts the absence of `hooks not registered`, `unknown
  device`, `unsupported this era`).
- Kernel panics carry the subsystem prefix too: `proc: table full`,
  `fpu: kernel-SIMD selftest FAILED: {why}`.
- Measurement or generator output is printed by `#[ignore]`d tests, not by
  the suite.

## Comments

**When to Comment:**
- Every module opens with a `//!` header stating: what it is, the donor file
  when it is a port ("semantics ported from 9k's `devpipe.c` + `qio.c`"), the
  requirement and decision IDs in parentheses (`(SMP-12, D-26)`), the
  load-bearing invariants in prose, and a "what is not here yet" paragraph
  (`port/src/devpipe.rs:1-49`, `port/src/smp.rs:1-45`, `port/src/chan.rs:1-33`,
  `port/src/devip.rs:1-40`).
- `///` on every `pub` item, including `const`s and statics, with units and
  ranges where relevant. First paragraph short (`#![allow(clippy::too_long_first_doc_paragraph)]`
  exists only at the `port` root; keep doc leads to one sentence elsewhere).
- Inline `//` explains WHY and cites the record: the plan (`05-22 Task 2`), the
  research pitfall (`Pitfall 4`), the test id (`T-04-39`), the measured number
  (`a probe linked for it carries 590 FP/SIMD instructions`,
  `xtask/src/main.rs:3841`). A comment that records a measurement keeps the
  number and the date.
- Decision IDs resolve to `.planning/phases/<NN>-*/<NN>-CONTEXT.md`; requirement
  IDs (`SMP-xx`, `MEM-xx`, `WIRE-xx`, `STD-Kxx`, `CORR-xx`, `DEBT-xx`) to
  `.planning/REQUIREMENTS.md`; guide constraints (`IG-Dnn`, `IG-V01`) to
  `.planning/intel/constraints.md`.
- Comments may mention `unsafe` in prose — the lint contract strips `//`
  comments before scanning (`xtask/src/lintcontract.rs:107-114`). Tests that
  must write a forbidden token build it with `concat!` so the scanner's own
  source never matches (`xtask/src/lintcontract.rs:676-683`).
- Keep historical deltas in `UNSAFE-AUDIT.md` and `.planning/`, not in code:
  code comments state the current invariant and its ID.

**Rust doc (in place of JSDoc/TSDoc):**
- `/// # Safety` on every `unsafe fn`/`unsafe trait`.
- Doctests are used exactly once, on purpose: the `compile_fail` example in
  `crypto/src/key.rs:212` proves the `KeyCapability` typestate (CRYP-04); it
  has its own `cargo test -p crypto --doc` leg. Do not add incidental doctests.

## Function Design

**Size:** no hard limit; keep a function to one screen by naming its steps as
helpers. Hot paths are explicit arithmetic over fixed-size arrays.

**Parameters:** slices and fixed arrays over pointers (`&[u8; N]` for an exact
wire layout); `&'static str` names; `impl Fn`/`fn` pointers for injected
behaviour; generics for storage seams (`ProcLog<R, F, L>` — record, frames,
lock — `port/src/proclog.rs`).

**Return Values:** the crate's `Result` alias; `Option` only when absence is a
normal outcome; guard types from lock constructors; `impl Iterator` for walks.
`#[inline(always)]` no-op twins under `#[cfg(not(debug_assertions))]` for
release-stripped diagnostics (`port/src/smp.rs:611-614,625-628`).

## Module Design

**Exports:** `pub mod` for what the arch crates or xtask consume;
`pub(crate)` for internal seams (`carve_chunk`, `copy_live_bytes`,
`setops::bitmap_and`); `pub(super)` inside `test_support` modules; `#[doc(hidden)]`
for a test-only seam that must be public because integration tests link the
crate without `cfg(test)` (`set_contention_hook_for_test`, `port/src/devmnt.rs:440-449`).

**Barrel Files:** none. Seams are `pub use` re-exports at the module root
(`port/src/chan.rs:44-47`) or the inline `pub mod setops`/`pub mod tpht` blocks
in `port/src/lib.rs:156-185`.

**Crate-root registration discipline (`port/src/lib.rs`, `ds/src/lib.rs`):**
- `#[forbid(unsafe_code)]` on the line above each `pub mod` (the lint
  contract checks the line above or the same line, `xtask/src/lintcontract.rs:296-320`).
- A comment block above each new module naming the plan and decision.
- Test-only modules declared in the trailing `#[cfg(test)]` block with a
  one-sentence reason.

**Dependency policy:**
- Exact `=` pins with `default-features = false` and a provenance comment
  (version, date probed, targets probed, features, what is deliberately off)
  on every entry — the shape of `crypto/Cargo.toml:6-84`; `Cargo.lock` is
  committed. No test-only crate enters `[dependencies]`: `roaring` is a
  `[dev-dependencies]` oracle only (`ds/Cargo.toml:18-19`).
- Only `port` depends on `crypto` and `ds` (R4); the arch crates reach them
  through `port::setops` / `port::tpht`.
- No `rand`, `proptest`, `mockall`, `serde_json` in the tree; test inputs are
  hand-rolled (see `TESTING.md`).
- `.cargo/config.toml` holds only the `xtask` alias; backend cfgs ride in a
  leg's `--config build.rustflags=[…]` argument, never globally (R5).

**Generated files:** `sys/include/rfork.h` is rendered from
`port/src/rfork.rs` by `cargo xtask rfork-header`; `cargo xtask test` fails on
a stale or missing copy (`xtask/src/rforkh.rs:72-88`). Never hand-edit it.

**Scope discipline (guide rule 4):** no software RAM encryption,
`PKEY`/`WRPKRU` page-fault hooks, or Rust rewrites of `6c`/`6a`/`6l`. Any
deviation needs an explicit `.planning/` ADR. No push without the owner's
word; no AI attribution in commits; the Harvey tree is read-only.

---

*Convention analysis: 2026-11-30*
