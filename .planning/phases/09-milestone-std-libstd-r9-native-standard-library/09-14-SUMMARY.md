# Plan 09-14 — aarch64: the std's second proof

**Started and executed 2026-12-10 on the host the owner named** (the
aarch64-darwin Mac), from `main` at `ac8d41bc` — the tick fix below — with
the stub grounded against the tree first (`09-14-RED.log` records the RED
and each fact the steps rest on).

## What was built

### The kernel half (aarch64 only)

- **`waitstop`** (the stub's open item, D-24-1): `Proc::exit_waiter`, the
  record/forget halves under `PROC_TABLE`, the wake from `exit_tail`, and
  the writer's loop that answers a note before taking the wait again —
  plan 09-13's x86_64 shape, ported to aarch64's own exit tail and wake
  critical section.  The std's join of a thread that did not say `DONE`
  now asks the kernel and gets an answer.
- **`sys_sleep`'s wake loop**: a child's exit wakes its parent whatever
  the parent is blocked on (`post_wait_record`), so an early wake is not
  necessarily a note.  The aarch64 sleep blocked once and reported every
  early wake as `interrupted`; it now judges the wake as x86_64's does
  (`Expired` / `Noted` / `TooEarly`).
- **The counter at EL0**: `CNTKCTL_EL1` clears both EL0 traps on the BSP
  and every secondary, so `CNTVCT_EL0`/`CNTFRQ_EL0` are readable; exec
  writes the generic counter's rate into `Tos->cyclefreq` (plan 09-04's
  one written field), which the std's `Instant` scales.
- **The Tos page moved to the top page**, the seed page below it.  It was
  the page below the seed — inside the stack's growth window — and the
  std's stack, a few KiB deep, overwrote `cyclefreq` and the thread-locals'
  slot.  Measured: `#c/sysstat` read through `std::fs` by `thrtest`'s
  parallelism check zeroed the parent's page; `Instant::now` then panicked
  with "the kernel published no TSC rate".  The pager's anonymous tiers
  also leave the Tos out, as `is_own_private_anon` already did.
- **A page inside a promoted 2 MiB block pins**: `pin_page` looked a page
  up in the mapping log by its exact VA alone, and a 2 MiB record names
  only the block's base.  `srvtest`'s `fork-arenas-apart` found it — the
  child's one-byte pipe write from the last page of a promoted 3 MiB
  arena was refused `pwrite: bad user buffer`.  `lookup_mapping` resolves
  the cover.

### The std floor (both architectures' file, aarch64's arms)

- `pal/r9/raw.rs`: the aarch64 wire — number in x0, arguments at SP+8
  upward, `SVC #0`, result in x0; `sys0`..`sys5`, `rfork_stack` (the child
  finds the entry and packet in the registers the trap restores), the
  note handler (the note at SP+16, the stack aligned for the call),
  `rdtsc` = `CNTVCT_EL0`, and `cyclefreq` from the Tos.
- `pal/r9/rt.rs`: the aarch64 `_start` (x0 = Tos, SP at the
  `[argc][argv…]` block, `main`'s code to `r9_main_returned`).
- `thread_local/key/r9.rs`: the Tos slot at the Tos page's top
  (`USTACKTOP − 8` on both architectures now).

### xtask and the images

- `std_build` no longer refuses a non-x86_64 target.
- The arm64 tree's chain is `bootfs`; it now carries the std's examples
  under `/arm64/bin`: rhello, fstest, thrtest, synctest, timetest,
  proctest, nettest, alloctest, srvtest, wc (standing in for Harvey's),
  semrace, elftest, Rust factotum and factotumtest, and `stdsuite` as a
  test target.
- `xtask/manifests/arm64/suite.toml` is generated from `bootfs.toml` by
  `cargo xtask std-upstream-manifest` (which now writes both arches);
  `suite-args`/`suite-check` take `--arch`, and the suite program path
  follows the image trees' `amd64`/`arm64` bin names.

### The gates

- `boot-r9-std-a64` (`nix/gates/std-r9-a64.sh`,
  `gates/aarch64/std-r9.expect`): boots bootfs at `-smp 2`, sets the
  venue (ramfs on /tmp, the loopback medium, 127.0.0.1/8 and ::1), and
  runs rhello (lines, args, exit code and `$status` reaching rc), the
  examples' own PASS lines (thrtest 25, timetest 11, synctest 12, fstest
  32, alloctest 12, proctest 16, nettest 15, srvtest 28, semrace,
  elftest) and Rust factotum's start.
- `boot-r9-std-suite-a64` (`nix/gates/std-suite-a64.sh`,
  `gates/aarch64/std-suite.expect`): the suite image, `/arm64/bin/stdsuite`
  and upstream's own 28 tests, each held to its pin by
  `cargo xtask suite-check --arch aarch64`.
- Both flake apps are on every system; both CI jobs run under explicit
  TCG.

## What the runs said

- **HVF, 2026-12-10** (the owner's Mac): the std gate's stages ALL PASS
  (`target/gates/std-r9-a64-local3/std-r9-a64.log`): rhello's three
  invocations, the seven std examples' own counts, semrace's PASS,
  elftest's PASS, and factotum's start.
- **HVF, the suite gate**: `/arm64/bin/stdsuite` came to **137 passed;
  0 failed; 15 ignored**, and upstream's 28 binaries to 28 of 28 held
  after the one platform count below — **29 of 29** in all
  (`target/gates/std-suite-a64-local/`).  The one count: upstream's
  `run-time-detect` is `#![cfg(any(target_arch = "x86",
  target_arch = "x86_64"))]`, so aarch64 runs 0 tests where x86_64 runs
  1; its aarch64 pin is 0.  `sync`'s 297 passed / 33 ignored is the same
  as x86_64's — including the mpsc test 09-13 recorded as unsteady on
  the 10 ms tick.
- **TCG, 2026-12-10**: the std gate's stages ALL PASS too
  (`target/gates/std-r9-a64-tcg/std-r9-a64.log`), on the same kernel and
  image under `qemu-system-aarch64 -accel tcg -cpu cortex-a72`, `-smp 2`.
  The suite gate under TCG came to **29 of 29 binaries held** as well
  (`target/gates/std-suite-a64-tcg/std-suite-a64.log`); the same counts
  as HVF's, `run-time-detect`'s zero included.
- **The host suite** after the changes: `cargo xtask check` clean,
  `cargo xtask test` 1,855 passed, 0 failed.

**What is not run here:** the x86_64 gates for the tick fix
(`ac8d41bc`) — the x64 ISO machinery is x86_64-linux's, and this host is
an arm64 Mac; CI's `boot-r9-std-x64`/`boot-r9-std-suite-x64` jobs and the
owner's linux boot-iso check are theirs.

## Findings, recorded

1. **Rust factotum's p9sk1-over-loopback leg fails on aarch64**:
   `factotumtest` passes `rc-mounted-factotum`, `spawn-and-srv-mount`,
   `ctl-masking-and-delkey` and `pass-protocol`, then answers
   `p9any-p9sk1-tcp-authsrv: unexpected cap: ""`.  On x86_64 the same
   binary passes all 12.  The std gate therefore starts the daemon (and
   proves it posts `/srv/factotum`) but does not run the 12 checks; the
   failure is the owner's to place (the leg, the mock authsrv under
   aarch64, or a kernel/net path).
2. **The Tos page was inside the stack's growth window** (fixed here):
   any aarch64 program that used more than ~4 KiB of stack lost the
   kernel's `cyclefreq` and its thread-locals' slot.  The std's suite
   could not have passed before the move.
3. **The 2 MiB pin cover** (fixed here): a user buffer in a promoted
   arena block was refused by every syscall that validates a user range.
4. **The tick fix** (`ac8d41bc`, before this plan's first commit): q35's
   sleep ticker was 10 ms; it is 1 ms now, the unit aarch64's is, so the
   mpsc test's 5 ms timeout and 10 ms sleep no longer share a tick.

## Deviations from the stub

- The stub's "entry at 0x10028" is the a.out era's INITTEXT.  The kernel
  loads ELF64 by its program headers (plan 09-18) and the linker script's
  `_start` is at **0x10000**; the gate's programs run there.
- The stub's "data on 64 KiB" is the a.out alignment's word.  The aarch64
  user linker script lays the ELF's loads out on the kernel's 4 KiB page
  (`-Clink-arg=-zmax-page-size=4096`, as x86_64's does on its own), and
  the kernel loads each by its program header.
- The stub says the suite's command lines must fit 32 arguments of 128
  bytes.  The driver runs one command line and one test name an argument
  (`suite-args`' `--test-threads 2`), and libtest's re-exec carries
  `__RUST_TEST_INVOKE` plus the test's name; every line fits.  The limit
  is recorded, not hit.
- The factotum leg is not a gate stage yet (finding 1).
