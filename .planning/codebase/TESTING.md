---
last_mapped_commit: 9f8125c69f8fef08a37dc56486e0047fbf19e024
last_mapped_at: 2026-11-30
---
# Testing Patterns

**Analysis Date:** 2026-11-30

> r9 is a no_std kernel, so nothing is tested in place. Every Rust test runs
> on the host (libtest), and the kernel itself is tested by booting it under
> QEMU and asserting markers on the serial wire. Three harness layers exist:
> host unit/integration tests orchestrated by `cargo xtask test`, Miri over the
> concurrent data structures, and QEMU boot gates (a Rust `boot-test` harness
> plus `expect` drivers exposed as Nix flake apps).

## Test Framework

**Runner:**
- Rust built-in `libtest` on the pinned `nightly-2026-01-30` (`rust-toolchain.toml`).
  No external test crates: no `rand`, `proptest`, `mockall`, `insta` or JSON
  crate anywhere in the tree (deliberate — see "Fixtures and Factories").
- Orchestration: the `xtask` crate. `cargo xtask` is the alias
  `run --package xtask --` (`.cargo/config.toml`). `TestStep::run`
  (`xtask/src/main.rs:3582-3743`) is the one entry point CI uses.
- Config: the workspace `Cargo.toml` (`[profile.dev] opt-level = 1`), the
  `check-cfg` list, and `xtask/src/test9p.rs` (the wire-pin file list).
  `[profile] panic = "abort"` applies to the kernel binaries; the test
  harness still unwinds, which `#[should_panic]` tests rely on.

**Assertion Library:**
- `assert!`, `assert_eq!`, `assert_ne!` from `core`, always with a message
  that names the invariant and carries the reproduction context
  (`"(seed {seed:#018x}, distribution {which}, step {step})"`).
- `.expect("…")` / `.unwrap_or_else(|e| panic!("{name}: …: {e}"))` on
  setup that cannot legitimately fail.
- `#[should_panic(expected = "<subsystem>: …")]` (14 sites, e.g.
  `x86_64/src/fpu.rs:1087-1101`, `port/src/allocator_tests.rs:124,155`) and
  `std::panic::catch_unwind` when the message is inspected
  (`port/src/smp.rs:925-986`).
- `let Err(payload) = result else { panic!("… was not caught") };` (let-else)
  for expected failures.

**Run Commands:**
```bash
cargo xtask test                                   # the whole host suite (CI's `tests` job)
nix develop -c cargo test -p port <filter>         # quick: one crate, one module or test name
cargo test -p ds tpht                              # the TPHT module only
cargo test -p xtask                                # xtask's own unit tests, the overlay's by-path tests and tests/threat_model.rs
cargo xtask test-9p                                # 9P2000.aead wire pins, one leg per file + scalar twins
cargo xtask check                                  # every check leg (arch bins, lib+tests, bare-metal cross legs)
cargo xtask clippy                                 # default leg
cargo xtask clippy --arch aarch64 --config virtshell   # the gated aarch64 cfg set
cargo xtask clippy --arch x86-64 --config q35cpu       # the gated x86_64 cfg set
nix develop -c cargo xtask miri [--seeds N]        # Miri over ds/src/tpht + ds/src/slab (64 seeds default)
cargo xtask rfork-header --check                   # the generated C header is not stale
cargo xtask ureg-check                              # Harvey ureg.h layouts match the pinned TrapFrame
cargo xtask boot-test --arch aarch64 --config virt # QEMU boot + ordered-marker assertion
cargo xtask gate --arch x86-64 [--accel tcg|kvm]  # golden invariant: boots to rio on q35, tree unmodified
cargo xtask gate --arch x86-64 --full              # every moved gate app in sequence
cargo xtask std --arch x86-64 --program thrtest      # one r9-built std program, into target/std/x86_64
cargo xtask std --arch x86-64 --test tests --program stdsuite   # a libtest target of sys/src/libstd_r9 (plan 09-13)
cargo xtask suite-args                            # what the suite gate runs (plan 09-13): a binary a line, with its budget
cargo xtask suite-check <capture>                 # the suite gate's verdict: a capture held to the pins
nix run .#boot-r9-smoke                            # a packaged expect gate (see gates.yml for all names)
R9_SMP=1 R9_ACCEL=tcg nix run .#boot-r9-smoke-x64  # the retained single-CPU leg
```
- No watch mode. No coverage command (see "Coverage").
- `boot-test`, `ureg-check`, `initrd` and the flake gate apps need
  `R9_HARVEY_DIR` (or `R9_HARVEY_DIR_ARM64`/`_AMD64`); unset is a hard
  error, there is no `../harvey` fallback (`README.md:64-66`).
- `miri` needs `R9_MIRI_TOOLCHAIN`, which only `nix develop` exports from the
  `toolchainMiri` derivation (`flake.nix:736`, `xtask/src/miri.rs:25,45-57`).
- Useful libtest flags: `-- --list`, `--nocapture`, `--test-threads=1`,
  `--ignored` (for the on-demand measurement runs).

## Test File Organization

**Location:**
- Unit tests: in-file, at the end — `#[cfg(test)] mod tests { use super::*; … }`.
  Counted tree-wide: 1,209 `#[test]` attributes (port 456, xtask 259,
  x86_64 245, aarch64 112, ds 88, crypto 49, riscv64 0). The executed count is
  higher because `cargo xtask test` runs several legs twice (crypto's
  scalar-backend twin, the aarch64 crate's virtshell-cfg leg, the test-9p
  legs).
- Topic modules instead of one `tests`: `mod <topic>_tests` —
  `aarch64/src/syscall.rs:2704-2996` (`noted_plan_tests`, `create_cexec_tests`,
  `stat_wire_tests`, `rfork_mask_tests`, `segattach_slot_tests`),
  `aarch64/src/proc.rs:4194-5053` (`rfmem_tests`, `sem_tests`,
  `fdgrp_release_tests`, `husk_sweep_tests`, `parent_ref_tests`,
  `family_arm_tests`, `sweep_tests`, `attach_tests`),
  `x86_64/src/proc.rs:5262,5473`, `aarch64/src/exec.rs:789` (`shebang_tests`),
  `aarch64/src/platform/virt/pci.rs:1111` (`cap_extents_tests`),
  `aarch64/src/platform/virt/bootconf.rs:209` (`bootconf_tests`).
- Crate-root test modules when a module's `#[forbid(unsafe_code)]` or
  `no_std` shape bars what the test needs: `port/src/<module>_tests.rs`,
  declared under `#[cfg(test)]` in `port/src/lib.rs:209-247` with a
  reason comment each.
- Integration tests: `port/tests/*.rs` (17 files; the 9P wire pins
  `aead_wire.rs`, `aead_tlv.rs`, `aead_transport.rs`, `aead_fid.rs`,
  `aead_negotiate.rs` and the device tests `devcons_test.rs`,
  `devmnt_test.rs`, `namespace_test.rs`, `paqfs_test.rs`, `fdt_test.rs`,
  `rfork_test.rs`, …), `crypto/tests/*.rs` (6 files),
  `xtask/tests/threat_model.rs` (a document check), and three of the std
  overlay's plain-memory files compiled by path (below).
- Shared helpers: `port/tests/common/mod.rs` + `port/tests/common/aead_link.rs`
  (an in-memory duplex 9P link); pulled in with `mod common;`
  (`port/tests/aead_negotiate.rs`, `port/tests/aead_transport.rs`).
- Fixtures: `port/tests/fixtures/probe-tree.paq` (+ its source tree),
  `crypto/tests/vectors/blake3_test_vectors.json`, `port/lib/test/fdt/test1.dtb`.
- RED evidence (records, never executed): `port/tests/05-0{4,5,6,7,9}-red-evidence.json`,
  `.planning/phases/*/<NN>-RED-task<N>.{json,log}`.

**Naming:**
- Test files: `<subject>_test.rs`, `aead_<subject>.rs` (port/tests),
  `<module>_tests.rs` (port/src root test modules).
- Test modules: `tests`, `<topic>_tests`, `test_support` (the stand-ins),
  `seam` / `host` (a swapped implementation), `test_hooks` (thread-local
  overrides), `test_frames` (a heap frame source).
- Test functions: snake_case sentences that state the property —
  `aead_wire_header_offsets_and_length`,
  `lock_rank_inversion_panics_naming_both_locks`,
  `last_holder_release_closes_the_mount_table`,
  `blake3_pin_official_hash_all_cases`,
  `a_wait_record_reaches_the_parent_it_names_and_nobody_else`. Harness-wide
  suites prefix with the suite: `lintcontract_rejects_unsafe_in_crypto`,
  `test9p_treats_zero_tests_as_an_error`, `miri_unset_variable_is_a_named_error`,
  `chacha20_pin_rfc8439_2_3_2`.
- A test that pins a numbered fact takes the number when useful:
  `blake3_vector_file_is_the_official_one`, `rfork_reserved_values_are_pinned`.

**Structure:**
```
port/src/<module>.rs            # production + #[cfg(test)] mod tests at the end
port/src/<module>_tests.rs      # root-level tests that need std/alloc/unsafe
port/tests/<subject>_test.rs    # integration: links port with cfg(test) UNSET
port/tests/common/{mod.rs, aead_link.rs}
port/tests/fixtures/
crypto/src/<module>.rs          # a few in-file pins (6)
crypto/tests/{rfc8439,rfc4231,rfc5869,blake3_vectors,keys,session}.rs
crypto/tests/vectors/blake3_test_vectors.json
ds/src/<module>.rs              # in-file tests incl. differential models
xtask/src/<module>.rs           # in-file tests over scratch trees
xtask/tests/threat_model.rs
xtask/tests/{futex_waiters,process_waitmsg,family_threads}.rs   # the overlay's plain memory, by path
<arch>/src/<module>.rs          # in-file tests; host legs run by cargo xtask test
sys/src/libstd_r9/tests/stdsuite/*.rs   # r9's std suite, libtest in a guest (plan 09-13)
gates/{aarch64,x86_64}/*.expect # boot-gate drivers
nix/gates/*.sh                  # their wrappers (flake apps)
xtask/src/std_upstream.rs       # upstream's own tests of the std: the targets, the suite gate's pins and its verdict
sys/src/libstd_r9/upstream/RESULTS.md   # what they came to in the gate's capture
.github/workflows/{xtask,gates}.yml
```

## Test Structure

**Suite Organization** (from `port/src/smp.rs:921-1101`):
```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn panic_message(payload: Box<dyn core::any::Any + Send>) -> String { … }

    // -- SMP-12: strictly increasing ranks acquire and release cleanly --

    #[test]
    fn lock_rank_valid_order_succeeds() {
        test_hooks::set_cpu_id(20);              // a cpu id no sibling test uses
        for (rank, name) in [ (LockRank::DevTop, "dev_top"), … ] {
            rank_before_acquire(rank, name);
        }
        assert_eq!(test_held_lock_count(), 6);
        …
    }

    // -- SMP-12: equal or lower rank panics naming BOTH locks (D-26) --

    #[test]
    fn lock_rank_inversion_panics_naming_both_locks() {
        test_hooks::set_cpu_id(21);
        rank_before_acquire(LockRank::ProcTable, "proc_table");
        let result = std::panic::catch_unwind(|| {
            rank_before_acquire(LockRank::FidShard, "fid_shard");
        });
        let Err(payload) = result else {
            panic!("rank inversion 50 -> 40 was not caught");
        };
        let msg = panic_message(payload);
        assert!(msg.contains("proc_table"), "names the held lock: {msg}");
        …
    }
}
```

**Patterns:**
- A `// -- <REQ-ID>: <property> --` banner and/or a `///` doc on each test
  stating what is pinned and the requirement or decision ID.
- Every test is self-contained: it sets its thread-local hooks at the top
  (a unique cpu id per test), and leaves no process-global state behind.
- Setup that must not fail: `.expect("the host table has room")`.
- Assertions carry a message; randomized loops add seed/step context.
- Section comments inside a test narrate each sub-case ("// An idle cpu (no
  waiting lock) never trips, however stale.").
- Private helpers live in the test module; cross-module stand-ins live in a
  `#[cfg(test)] mod test_support` marked `pub(super)`.

**Inspection-only accessors:** when a test needs to see private state, add a
`#[cfg(test)]` accessor rather than widening the production visibility:
`RoaringBitmap::container_kinds()` (`ds/src/roaring.rs:1004-1037`),
`smp::test_held_lock_count()` (`port/src/smp.rs:692-702`),
`framestore::test_frames::{HeapFrames, outstanding, budget}`
(`port/src/framestore.rs:331`).

## Mocking

**Framework:** none. Mocks are hand-written seams in the production module,
compiled only under `cfg(test)` or injected through once-only hook setters.

**Patterns:**

1. *Function-pointer hook structs, registered once* — the arch side port
   cannot see:
```rust
// port/src/devpipe.rs:138-162
#[derive(Clone, Copy)]
pub struct PipeHooks {
    pub current: fn() -> u64,
    pub block: fn(),
    pub wake: fn(&[u64]),
    pub note_pending: fn() -> bool,
}
static HOOKS: Lock<Option<PipeHooks>> = Lock::new("devpipe", None);
pub fn set_hooks(hooks: PipeHooks) {
    let node = LockNode::new();
    let mut guard = HOOKS.lock(&node);
    assert!(guard.is_none(), "devpipe: hooks registered twice");
    *guard = Some(hooks);
}
```
   Tests register stubs over test statics via `std::sync::Once` because the
   setter is once-only and the crate's unit tests share one binary
   (`port/src/devip_tests.rs:94-95,177`).

2. *Thread-local hooks for per-CPU state* — each test thread simulates its
   own cpu, so parallel tests never observe one another:
```rust
// port/src/smp.rs:823-919
#[cfg(test)]
pub mod test_hooks {
    std::thread_local! {
        static CPU_ID: Cell<Option<usize>> = const { Cell::new(None) };
        static TICKS: Cell<u64> = const { Cell::new(0) };
        static IRQ_DEPTH: Cell<usize> = const { Cell::new(0) };
        static ONLINE_MASK: Cell<u64> = const { Cell::new(0b1) };
        …
    }
    pub fn set_cpu_id(id: usize) { CPU_ID.with(|c| c.set(Some(id))) }
    pub fn advance_ticks(d: u64) { TICKS.with(|c| c.set(c.get() + d)) }
    …
}
```
   Production entry points branch on `#[cfg(test)]` first
   (`port/src/smp.rs:153-159`). The same pattern gives `aarch64/src/fpu.rs:195-199`
   and `x86_64/src/fpu.rs` a per-thread `this_cpu()`.

3. *A swapped implementation*: `x86_64/src/kstack.rs:234-275` compiles
   `mod live` for the kernel and `mod host` (a zeroed heap block per slot)
   for tests, exporting one or the other with `#[cfg(…)] pub use`.
   `aarch64/src/maplog.rs:98` `mod seam` supplies page-aligned heap frames,
   counted per thread so a test can prove every frame came back.

4. *`test_support` stand-ins*: `aarch64/src/proc.rs:4703-4746`
   (`mock_in_table`, `empty_table_slot`, `slot_names`, `set_state` — a
   process with no pages, no stack and a null root table, placed in the real
   `PROC_TABLE`); `port/src/proclog.rs:468-518` (`Rec`, `TABLE`, `TableLock`,
   `type Log = ProcLog<Rec, HeapFrames, TableLock>`).

5. *The "mock doctrine"* for arch code: the mock IS real host memory —
   "the segment IS the buffer's address range, so kernel-side accesses through
   the 'VA' genuinely hit the mock's bytes" (`x86_64/src/proc.rs:4209-4237`,
   `mock_segments()` / `mock_proc()`). No page tables exist on the host.

6. *Scripted devices*: `crate::devip::phyadapt::ScriptedDev` and
   `install_test_stack()` drive the real smoltcp stack with crafted packets;
   time moves through an advanceable stub clock (`TEST_TICKS`), never
   `sleep` (`port/src/devip_tests.rs:1-42`).

7. *Generic parameters as the seam*: `ProcLog<R, F, L>` takes the record,
   the frame source and the lock, so a host test supplies its own of each
   while both arches run the one protocol.

8. *Injected environment and runner in xtask*: `resolve_toolchain(lookup: &dyn Fn(&str) -> Option<String>)`
   (`xtask/src/miri.rs:46-57`), `run_specs(specs, runner: &mut dyn FnMut(&CommandSpec) -> Result<LegOutcome>)`
   (`xtask/src/test9p.rs:165-182`), scratch trees under `env::temp_dir()`
   (`fixture()` in `xtask/src/lintcontract.rs:612-674`, the same `scratch()`/
   `write()` pair in `test9p.rs`, `miri.rs`, `rforkh.rs`).

9. *Test-only seam that must be public* (integration tests link `port`
   without `cfg(test)`): `#[doc(hidden)] pub fn set_contention_hook_for_test`
   (`port/src/devmnt.rs:440-449`) — "test-only by convention".

**What to Mock:**
- The arch side: block/wake, current pid, tick/clock, IRQ state, cpu id,
  frame source, user memory, page-table aliasing.
- Hardware: a scripted PHY device; the Harvey tree (scratch dirs); the
  toolchain and cargo (closures); QEMU (never — gates run it for real).

**What NOT to Mock:**
- The synchronization primitives under test (`Lock`, `IrqSpinLock`,
  `RunQueues`, `BusyCell`) — run them multi-threaded on the host instead.
- The data structures (`FidTable`, `FlattenedTphtShard`, `SlabSlots`,
  `RoaringBitmap`) — use a model or oracle, not a mock.
- smoltcp — it compiles for the host, so the real stack is driven.
- The crypto primitives — pin them against published vectors.
- The 9P byte layout — expected bytes are written by hand from the field
  list, never produced by the encoder under test (`port/tests/aead_wire.rs:1-10`).
- The image format — a real baked `.paq` fixture.

## Fixtures and Factories

**Test Data:**
```rust
// ds/src/roaring.rs:1044-1074 — eight literal seeds; every case reproduces from its seed
const SEEDS: [u64; 8] = [
    0x0000_0000_0000_0001, 0x5DEE_CE66_D1CE_4B1D,
    0x1234_5678_9ABC_DEF0, 0xDEAD_BEEF_CAFE_F00D,
    0x0F1E_2D3C_4B5A_6978, 0xA5A5_5A5A_1234_4321,
    0xFFFF_FFFF_0000_0000, 0x9E37_79B9_7F4A_7C15,
];
/// SplitMix64: a seeded generator with no dependency (no `rand`, no `proptest`).
struct SplitMix64 { state: u64 }
impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}
for seed in SEEDS {
    for which in 0..5usize {                     // five value distributions
        let mut rng = SplitMix64::new(seed ^ (0x9E37_79B9_7F4A_7C15u64.wrapping_mul(which as u64 + 1)));
        let mut bitmap = RoaringBitmap::new();
        let mut model: BTreeSet<u32> = BTreeSet::new();
        let mut oracle = ::roaring::RoaringBitmap::new();
        for step in 0..400 + which * 25 { … assert_eq!(bitmap.len(), oracle.len(), "… (seed {seed:#018x}, distribution {which}, step {step})"); }
    }
}
```
- *Differential oracles*: a `BTreeSet<u32>` model plus the `roaring` crate as
  a `[dev-dependencies]` oracle (`ds/Cargo.toml:18-19`); scalar vs SIMD
  kernels pinned word-for-word (`ds/src/setops.rs`, `ds/src/setops_simd.rs`);
  incremental vs one-shot hashing (`crypto/tests/blake3_vectors.rs:160-200`).
- *Published vectors*: RFC 8439 §2.3.2/§2.4.2 (`crypto/tests/rfc8439.rs`),
  RFC 4231, RFC 5869; the official BLAKE3 `test_vectors.json` committed byte
  for byte and embedded with `include_str!`, its sha256 and licence recorded
  in the header, parsed by a fixed-shape extractor so no JSON crate enters the
  tree (`crypto/tests/blake3_vectors.rs:1-101`). Expected values are never
  re-derived from the implementation under test.
- *Hand-written wire bytes* with a distinct byte in every field so a swapped
  offset cannot pass (`port/tests/aead_wire.rs:37-53`).
- *Boundary lists*: `[0, 1, 2, 65_534, 65_535, 65_536, 65_537, 131_071, u32::MAX - 1, u32::MAX]`
  (`ds/src/roaring.rs:1083-1084`); block sizes `63, 64, 65`; tag lengths 0, 8, 32, 33.
- *Factories*: `mock_proc()`, `mock_segments()` (`x86_64/src/proc.rs`),
  `fresh()` and `ns_with_mounted_writer()` (`aarch64/src/proc.rs`),
  `fixture(name)` — a minimal tree that satisfies every lint rule, which a
  test then breaks in one file (`xtask/src/lintcontract.rs:627-674`),
  `frame(n)`, `Rng(u64)` (`port/src/proclog.rs:532-545`).

**Location:** inline in the test module (the prevailing style); binary
fixtures under `port/tests/fixtures/`, `crypto/tests/vectors/`,
`port/lib/test/fdt/`.

## Coverage

**Requirements:** None enforced — no `tarpaulin`, `llvm-cov` or `grcov` in
the tree. The equivalent discipline is traceability: every requirement row in
`.planning/REQUIREMENTS.md` is mapped to an automated command in the phase's
`<NN>-VALIDATION.md` (`05-VALIDATION.md:40-71`), and the "no silent pass"
rules below make a vanished test visible without a coverage number.

**Hard rules that stand in for coverage:**
- A leg that runs zero tests is an error (`xtask/src/test9p.rs:184-220`,
  `xtask/src/miri.rs:144-151`).
- A listed test file that is missing fails before anything runs
  (`test9p::preflight`, `xtask/src/test9p.rs:139-160`).
- New wire-pin files must be added to `PORT_TESTS` in
  `xtask/src/test9p.rs:53-57` so they get their own leg and scalar twin.
- The static contracts (`lintcontract::check`, `rforkh::check`) run before
  any cargo leg (`xtask/src/main.rs:3595-3602`).

**View Coverage:**
```bash
cargo test -p port -- --list | grep -c ': test$'      # count tests in a crate
cargo xtask test --verbose                            # the legs as they run
```

## Test Types

**Unit Tests:**
- In-file `#[cfg(test)] mod tests`; host only (`no_std` is switched off
  under `test`). Scope: one module's pure logic, arithmetic, codecs,
  state machines. Fast — the whole host suite is the "~30 seconds" quick run
  (`05-VALIDATION.md:24-26`).
- `debug_assertions` are ON in test builds, so the rank stack and watchdog
  are live in unit tests.

**Integration Tests:**
- `port/tests/*.rs` link `port` as a plain dependency, so `cfg(test)` is
  UNSET inside the library: the `#[cfg(test)]` hooks do not exist and the
  rank/watchdog checks skip themselves (`cpu_debug_identity_is_real`,
  `port/src/smp.rs:570-599`). These tests drive the public API plus the
  `set_hooks` setters; they are where the "hooks not registered" error path
  is real.
- `cargo xtask test` runs them with `--lib --tests` per package.
- **The std overlay's plain memory, by path** (plan 09-13's third): a file of
  `sys/src/libstd_r9/overlay/files/std/src/` that is plain memory under its
  caller's lock is compiled on the host with `#[path = "..."] mod <name>;`,
  and one shim module answers the `std` paths it names (`mod boxed` for
  `waiters.rs`, `mod sync` for `family.rs`) — `xtask/tests/futex_waiters.rs`,
  `process_waitmsg.rs`, `family_threads.rs`.  In a guest a lost waiter or a
  lost slot is only a hang; here it is a failed assertion.  A file that calls
  a syscall cannot be compiled this way, so what is asked of the kernel about
  a table's entry stays in a file that can (`os.rs`), and the guest's leg is
  the check that exercises both (`thrtest`).
- **The std's own suite, in a guest** (plan 09-13, STD-07): `sys/src/libstd_r9/tests`
  is a package of its own — `stdsuite`, one libtest target, a module per
  backend (`alloc`, `env`, `fs`, `io`, `net`, `os_r9`, `path`, `process`,
  `sync`, `thread`, `time`, and `pal`, the kernel's own verbs) — built by
  `cargo xtask std --arch x86-64 --test tests --program stdsuite` and a
  member of the chain image at `/amd64/bin/stdsuite`.  libtest runs every
  test in a process of its own (`-Zpanic-abort-tests`), so a test's death
  is its own failure.  A test that needs a child runs one of the
  `#[ignore]`d fixtures — this program again — the way libtest runs any
  test, with `__RUST_TEST_INVOKE` naming it (`support::again`); a fixture
  that returns exits 50, libtest's own answer for a passed test
  (`support::PASSED`).  A test's name says what it pins: `not_built_…` is
  what the std does not build (`Command` searches no `PATH`, `home_dir` is
  `None`), `limit_…` what the kernel keeps as it has it (a sleep may end a
  tick early; a note pulls nothing out of `rendezvous(2)`), each with its
  reason in its comment.  No test draws a random number; no timing is
  asserted tighter than a kernel tick (`support::TICK`); a test's own
  directory under `/tmp` is `support::scratch`, removed at its end.
- **Upstream's own tests of the std, and the suite gate** (plan 09-13,
  STD-07): `library/std/tests` of the pinned nightly — twenty-eight
  programs — are built for r9 into the suite image
  (`xtask/manifests/amd64/suite.toml`, `/t/<name>`) over the overlaid
  copy, with six edits in four files (`TEST_EDITS` in
  `xtask/src/std_overlay.rs`: `rand` is a xorshift, the tree building no
  crate of the registry; one test takes an ignore its neighbours carry).
  The gate `boot-r9-std-suite-x64` (`nix/gates/std-suite-x64.sh`,
  `gates/x86_64/std-suite.expect`) boots it at -smp 2 and runs
  `/amd64/bin/stdsuite` and then each upstream binary in the foreground —
  nothing is typed into the console while a binary runs — with its output
  kept in a file and read back between two markers; each binary has a
  budget, at least eight times its time under TCG on two E-cores alone
  and never under 600 s (`xtask::std_upstream::PINS`), and a budget
  spent says how many processes exited meanwhile — many, a slow runner's
  day; none, a hang.  The verdict is the capture's, read by
  `cargo xtask suite-check`: every binary is held to a pin
  (`xtask::std_upstream::PINS` — rc's status and libtest's counts), so a
  test that goes missing, or one that begins to fail, is red.  What they
  came to is `sys/src/libstd_r9/upstream/RESULTS.md` (its table is
  `cargo xtask std-upstream-report <capture>`'s).  No test is left out:
  the gate gives libtest no `--skip`, and a row that says a target
  filtered some is a finding.  The gate's mode is libtest's own:
  `--nocapture` gives a test's process the harness's streams, and what a
  thread left behind holds of the test's pipes is not seen there — it
  hung the suite for good in the gate's mode until the exit closed the
  program's descriptors (`sys/src/libstd_r9/README.md`, "The join and the
  exit").

**Arch-crate host tests:**
- `cargo xtask test` runs `cargo test --package <arch> --bins --target <host triple>`
  for the crate matching the host arch (`xtask/src/main.rs:3681-3713`); the
  aarch64 crate additionally runs under the `virtshell` cfg set so
  `dev_exec`/`dev_ether`/`dev_ip` pure logic is pinned on the host.
- On an x86_64 host the aarch64 tests run under qemu user emulation; CI has
  a native lane on `ubuntu-24.04-arm` (`.github/workflows/xtask.yml:103-109`).
  `riscv64` has no tests and no test leg.
- The "mock doctrine" applies: what needs no page tables is tested through
  mocks; what needs page tables is left to the boot gates.

**Doc Tests:**
- One deliberate `compile_fail` doctest proves the `KeyCapability` typestate
  (`crypto/src/key.rs:212`, CRYP-04); it has its own leg
  (`cargo test --package crypto --doc`, `xtask/src/main.rs:3631-3643`).
  `--lib --tests` does not run doctests, which is why the leg exists.

**Scalar-backend twins:**
- The host build links sha2's hardware path and chacha20's NEON/AVX2
  backend; the kernels run scalar code. Every crypto/wire leg therefore has a
  twin forced with `--config build.rustflags=["--cfg","chacha20_backend=\"soft\"","--cfg","sha2_backend=\"soft\""]`
  (`xtask/src/main.rs:3645-3666`, `xtask/src/test9p.rs:59-67`). The flags
  ride in the leg's own argument vector, never in `.cargo/config.toml` (R5).

**Miri:**
- `cargo xtask miri` runs `cargo miri test --package ds --lib <module>` for
  `tpht` and `slab` with `-Zmiri-many-seeds=0..64`
  (`xtask/src/miri.rs:30,107-123`). Not part of `cargo xtask test` — run it
  when `ds/src/tpht/` or `ds/src/slab.rs` changes (`05-VALIDATION.md:33`).

**Static-contract and document tests:**
- `xtask::lintcontract::check` (R1–R7, `xtask/src/lintcontract.rs:46-67`) over
  the real workspace and over scratch fixtures.
- `xtask::rforkh::check` — `sys/include/rfork.h` must equal the rendering of
  `port/src/rfork.rs`.
- `xtask/tests/threat_model.rs` reads `docs/threat-model.md` at run time and
  compares its scope boundary to the compendium's section 1.

**E2E / Boot Gates (the kernel's real tests):**
- *`cargo xtask boot-test`*: a Rust harness that builds, boots on a serial
  socket (`UnixStream`) and walks an ordered `BootStage` state machine over
  marker constants (`xtask/src/main.rs:965-1336, 1518-1725, 1825+`), with a
  negative scan (`negative_scan_hit_for`, `unimplemented_hit`) for `FAIL`,
  `unimplemented`, `panic`. TCG-sized timeouts
  (`BOOT_TEST_TIMEOUT_SECS = 300`, first-marker 20 s × `TCG_FIRST_MARKER_MULT`).
  Always builds the image it tests in the same invocation.
- *`expect` drivers* `gates/{aarch64,x86_64}/*.expect` (7 aarch64, 14 x86_64),
  each wrapped by `nix/gates/<name>.sh` and exposed as a flake app
  (`nix run .#boot-r9-<name>`). Anatomy, from `gates/aarch64/smoke-r9.expect`:
  - header comment lists the stages, the env contract and the exit codes
    (0 all pass, 1 names the failed stage, 2 contract violation);
  - `foreach v {R9_KERNEL R9_DTB R9_INITRD R9_SMOKE_LOG}` → `exit 2` if unset;
  - `exec rm -f $env(R9_SMOKE_LOG)` — a fresh capture per run, then
    `log_file` after the spawn;
  - `spawn $QEMU … -name $run_tag; set spawn_pid [exp_pid]`;
  - `proc cleanup {}` kills qemu's process group;
  - `proc stage {name re}` prints `stage ok — <name>` or
    `TIMEOUT at stage: <name>` / `qemu exited (EOF) at stage: <name>` and exits 1;
  - `expect_before` fast-fails on fatal markers anywhere in the boot
    (`panic|Unhandled interrupt`, `proc: table full`, `pushword but no argv`);
  - presence assertions only, never interleaving order; CRLF-tolerant
    substrings; typed commands are echoed by the console, so a response is
    staged as TWO occurrences and captured output is stripped through its
    first newline before asserting;
  - whole-capture post-passes: ABSENCE of regression words, PRESENCE of
    required lines, exact counts (`$spawned != 640`);
  - `set timeout 600` per stage (TCG-sized).
- *Gate wrapper discipline* (`nix/gates/smoke-r9.sh`): `set -e` with an
  `err()` that prints `error: …` and exits 1; step 0 validates the tree
  contract (`HARVEY-TREE`, `Cargo.toml`, kernel package, `mkpaqfs`) loudly
  before anything runs; the image is assembled by `cargo xtask image`; an
  EXIT trap sweeps survivors with `pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}"`
  keyed on a per-run unique tag, never a kernel-name class; a post-pass
  asserts the negative on the capture (`aeadloop: active` must not appear on
  a default boot). "Markers are the ONLY proof — the supervisor's exit
  status is never trusted."
- *Known expect pitfalls*: keep `log_user` ON (expect 5.45 writes nothing to
  `log_file` otherwise); declare `global env` in any proc that reads
  `env(...)`; set `match_max` after `spawn`; strip the echoed command line
  before presence-asserting output.
- *`cargo xtask gate`*: the golden invariant — assembles `image:cpu`, builds
  the `q35cpu` kernel, boots with drawterm, proves rio is serving, runs the
  unchanged control (no rio), and verifies the Harvey tree is unmodified;
  prints `GATE PASS quick x86_64 run=<id>` or `GATE-FAIL <reason>`
  (`xtask/src/gate.rs:1-33`). `--full` runs every moved gate app and records
  `target/gate/<run-id>/full.tsv`. `--accel kvm` never silently downgrades
  to TCG (`GATE-VENUE kvm-unavailable`).

**CI wiring:**
- `.github/workflows/xtask.yml` (push/PR to `main`): `lint` (check + default
  clippy + the two gated clippy legs), `tests` (`cargo xtask test`), one
  `build-*` lane per cfg config (`x86_64`, `aarch64`, `aarch64 virtshell`,
  `virtchurn`, `virtcpu`, `riscv64`), `test-aarch64-host` (arm runner), and
  `boot-test-x86-64` (three q35 profiles under explicit TCG inside
  `nix develop`).
- `.github/workflows/gates.yml` (every push): about twenty `nix run .#boot-r9-*`
  jobs. Every gate runs at `-smp 2` (the two-CPU golden invariant); one
  `-smp 1` smoke per architecture (`R9_SMP=1`); hosted runners pass an
  explicit `R9_ACCEL=tcg` (no silent downgrade); no `continue-on-error`
  masking — a red gate turns the workflow red on the commit; actions pinned
  by full commit sha; `permissions: contents: read`.
- The owner's Linux KVM host is the hardware witness for the stress,
  pressure and AVX2 legs (`scripts/kvm-evidence.sh`); the aarch64 HVF pass is
  the owner's on the Mac.

## Common Patterns

**Async Testing:** Not applicable — there is no async runtime. smoltcp's
`async` feature only un-gates its waker plumbing; the bridge is driven by
hand and time is advanced through a stub clock, never with `sleep`.

**Concurrency Testing:**
```rust
// port/src/smp.rs:1054-1079
#[test]
fn smp_shootdown_request_completes_when_remote_polls() {
    use std::sync::{Arc, Barrier};
    test_hooks::set_cpu_id(24);
    test_hooks::set_online_mask((1 << 24) | (1 << 25));   // disjoint cpu sets per test
    let start = Arc::new(Barrier::new(2));
    let stop = Arc::new(AtomicBool::new(false));
    let (start_b, stop_b) = (Arc::clone(&start), Arc::clone(&stop));
    let poller = std::thread::spawn(move || {
        test_hooks::set_cpu_id(25);
        start_b.wait();
        while !stop_b.load(Ordering::Relaxed) { poll_shootdown_if_pending(); std::thread::yield_now(); }
        test_hooks::flush_count()
    });
    start.wait();
    let seq = request_shootdown(Some(0x9000));
    stop.store(true, Ordering::Relaxed);
    assert!(poller.join().expect("poller thread") >= 1, "the remote cpu flushed through its poll");
    assert_eq!(test_hooks::my_ack(), seq, "the initiator's ack is current");
}
```
- Process-global statics (the devip stack, hooks, shootdown cells) →
  serialize with `static SEAM_TEST_LOCK: Mutex<()>` and take it as
  `let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());`
  (`port/src/devip_tests.rs:94,2577`); register hooks once with `Once`.
- Stress tests spawn real threads: `port/src/sched.rs:364-381` (four threads
  over `RunQueues<4>`), `ds/src/slab.rs:834,910`, `ds/src/tpht/flattened.rs:1175-1189`,
  `ds/src/tpht/growing.rs:1302` (`thread::scope`), `port/src/mcslock.rs` lock
  contentions. These are the tests Miri re-runs with 64 seeds.

**Error Testing:**
```rust
// crypto/tests/rfc8439.rs:124-192
assert_eq!(
    chacha20_xor(&RFC_KEY, &RFC_CIPHER_NONCE, u32::MAX, &mut buf),
    Err(Error::CounterOverflow),
    "block index u32::MAX is never produced ({len}-byte buffer)"
);
assert!(buf.iter().all(|&b| b == 0xa5), "an overflow refusal must leave the buffer untouched");
```
- Error paths assert the exact typed error AND the post-condition (buffer
  untouched, state unchanged, nothing closed).
- `#[should_panic(expected = "fpu: nested kernel_begin")]` for invariant
  panics whose message is fixed; `catch_unwind` when several substrings of
  the message are checked.
- Harness negative controls are tested like code: a leg that reports zero
  tests fails, a missing file fails, the first failing leg stops the run
  (`xtask/src/test9p.rs:430-514`), the gate's failing direction exits non-zero
  with `GATE-FAIL rio-not-serving` (`cargo xtask gate --force-no-rio`).
- `#[ignore = "…"]` is reserved for on-demand measurement/generator runs —
  three in the tree (`port/src/pagecache.rs:1521`,
  `ds/src/tpht/measure.rs:278`, `ds/src/tpht/flattened.rs:768`) — never for
  a broken test.

**RED → GREEN discipline (IG-V01):**
1. *RED*: commit a failing pin first and keep the evidence — command, exit
   code, target test, output, expected vs actual — as
   `.planning/phases/<phase>/<NN>-RED-task<N>.json` or `.log`
   (`.planning/phases/09-milestone-std-libstd-r9-native-standard-library/09-03-RED-task3.log`)
   or `port/tests/<plan>-red-evidence.json`. For a gate, RED is the new
   stage failing on the kernel WITHOUT the fix, recorded with the capture's
   tail.
2. *Implement.*
3. *GREEN twice, consecutively* — boot gates: twice under TCG and/or KVM,
   with stage counts recorded ("GREEN twice under TCG with the five other
   aarch64 gates at their usual stage counts", `.planning/STATE.md:715-717`).
4. *Advance the pin.*
- Sources: guide rule 1 (`docs/r9_implementation_guide_for_agentic_developers_v3_0.md:49`),
  IG-V01 (`.planning/intel/constraints.md:195-198`), D-03
  (`.planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-CONTEXT.md:27`).
- "Not a flake until the log says so": a red gate is a real defect until its
  log has been read (`.planning/STATE.md:778`).

**Adding a test — where it goes:**
- Logic in a `port`/`ds`/`crypto` module → in-file `mod tests`. If it needs
  `unsafe` or `std` under a forbidden module → `port/src/<module>_tests.rs`
  registered in `port/src/lib.rs`.
- 9P wire/session behaviour → a new `port/tests/aead_<subject>.rs`, added to
  `PORT_TESTS` in `xtask/src/test9p.rs`, with hand-written expected bytes.
- Arch logic that needs no page tables → an in-file `<topic>_tests` module
  using the mock doctrine; anything that needs real page tables, devices or
  SMP → a boot-gate stage, not a host test.
- A new boot marker → a `stage` in the relevant `.expect` (and/or a marker
  constant and `BootStage` in `xtask/src/main.rs`), plus the stage count in
  the gate's `ALL STAGES PASS` line.
- A new gate → `nix/gates/<name>.sh` + `gates/<arch>/<name>.expect` + an
  `apps`/`packages` entry in `flake.nix` + a job in
  `.github/workflows/gates.yml` + the `FULL_APPS_*`/`FULL_APP_OUT_DIRS_*`
  tables in `xtask/src/gate.rs` (both are pinned by tests there).
- A new cfg → a `check-cfg` entry in `Cargo.toml` AND a CI build lane.

---

## Update 2026-12-21 — launch-base gates, desktop and GPU evidence

- **Common-base gates (LB-1/LB-3/LB-4).** Moved `boot-r9-*` apps keep their app
  name, pass marker and CI job; the app becomes a one-line `mkVmApp` alias to
  `nix run .#r9-vm -- gates/nix/<gate>.nix`. The prelude
  (`nix/launch/prelude.expect`) owns spawn, capture, timeout, panic and
  `r9-system: FAIL` checks, the whole-capture check and the wall-clock line;
  each series keeps a tail under `gates/<arch>/*.tail`. Each moved gate is
  proven by two green runs and normalized capture parity against its retired
  script's baseline (`docs/r9-x64-gate-venues.md`: LB-3 Task 6, LB-4 Steps
  1–2). `cargo xtask gate`'s full-tier app pin exempted the `r9-vm` smoke app
  (`a0b8abe0`).
- **Desktop evidence rules (Contract 6).**
  `docs/r9-desktop-convergence-plan.md` §9.2 is the shared rule table
  (E-BOOT-1/2, E-LOGIN-1, E-RES-1, E-LIVE-1..3, E-INPUT-1..3, E-FALLBACK-1,
  E-ACME-1, E-PLUMB-1, E-SAM-1, E-PROGS-1), with results in §9.3–§9.5.
  `nix/gates/desktop-root-evidence.sh` boots launch-base roots through the
  `r9-vm` plan and writes meta/captures under `target/gates/` (the paqfs
  `desktop-evidence.sh` was retired at S-C).
  `nix run .#r9-vm -- gates/nix/desktop-a64.nix` and `desktop-x64.nix` are the
  declaring gates (also reached by the `boot-r9-desktop` alias; manual/local
  only, D-32; no CI jobs). The tails `gates/aarch64/desktop-a64.tail`
  (two-boot convergence markers) and `gates/x86_64/desktop-x64.tail`
  (QMP/pixel-driven seat) apply them; `boot-r9-desktop-x64` is the interactive
  release app.
- **GPU/Venus gates.** `gates/gpu/gpu-smoke.sh` runs the 2D/GL device on both
  architectures (`qemu-virgl` on Darwin for the cocoa legs);
  `gates/gpu/desktop-smoke-x64.sh` is T5's q35 desktop kernel gate (KVM/TCG
  legs: bootargs, host, resize, control); `gates/nix/gfx05-x64.nix` runs via
  `gates/x86_64/gfx05-x64-window.sh <hook|software> nix run .#r9-vm --
  gates/nix/gfx05-x64.nix` with `gates/x86_64/gfx05-x64-count.py` reading
  grabs; `gfx05-a64` is a flake app over `gates/nix/gfx05-a64.nix` on the
  release `virtdesktop` kernel (`68a39824`).
  `checks.<system>.venus-oracle` runs 19 `r9-venus` + 4 `gfx05` tests against
  `gates/gpu/venus-oracle`. `cargo xtask test` does not build the `x86_64`
  crate under a q35 desktop cfg (`dev_exec` + `dev_ether`; plan 14-02 §7 gap
  8b); `tools/mig-verify` does not compile since T3 removed `host_blit`
  (T7 finding 7). The options reference (`docs/r9-nix-options-reference.md`,
  395 leaves) is pinned by `r9-nixcfg` and `tools/nixcfg-parity` options
  tests; regenerate with `R9_UPDATE_OPTION_DOCS=1`.
- **Known test gaps (this tree):** no CI job runs the desktop or GL gates
  (D-32); the x86_64 desktop gate's E-LIVE-1..3, E-INPUT-1/2, E-FALLBACK-1,
  E-ACME-1, E-PLUMB-1 and E-SAM-1 rules are NOT RUN and T5's resize rule is
  NOT MET (recorded); `boot-r9-mem-pressure` stays legacy on the documented
  paqfs exception (arm64 `bootfs.paq` not supplied by `r9-vm`), the four swap
  gates are blocked on the resident-daemon footprint, the Step 5 multi-guest
  gates on `mesh.rs:1278 RootVfs` (plus `cpu-session-x64` venue), and
  `boot-r9-services-x64` is held RED on pre-existing H20 failures;
  `boot-r9-tier1-x64` / `boot-r9-std-suite-x64` are unblocked but not moved.
  LB-4 closing counts/retired lists are in `docs/r9-x64-gate-venues.md`.

---

*Testing analysis: 2026-11-30; launch-base and Phase 14 update: 2026-12-21*
