# Deferred items — Phase 5 (plan 05-08)

Out-of-scope discoveries made during plan 05-08, not fixed by it:

- **devether.rs's block loops keep a pre-existing 2-CPU check/register gap.**
  `read_data` / `write_data` do `netif::pop_frame` (or `tx_post`) in one
  INGRESS acquisition, drop the lock, then `register_rx_waiter` /
  `register_tx_waiter` in a SECOND acquisition, then `block()`.  On two
  CPUs an IRQ on the sibling can land between the empty/full check and the
  registration: it queues the frame, drains an empty waiter set, and sends
  no wake — the reader parks with a queued frame.  Closing it needs the
  check and the registration in ONE critical section (a structural change,
  Rule 4), plus the same `prepare_block()` arm the plan gave
  devpipe/devcons/devip-conv.  Plan 05-08's audit scope was explicitly
  `devpipe.rs`, `devcons.rs` and `devip/conv.rs`, and netif.rs's BusyCell →
  IrqSpinLock conversion (this plan) does not alter the window's shape.
  **Closed 2026-11-30 (`38c6923`, at the owner's word "sort the lost wake up
  in the ether device"; found still open by the codebase map's concerns
  pass).**  The read's check and registration are one INGRESS acquisition
  (`netif::pop_frame_or_register`); the write's check cannot share it (the
  driver's `tx_post` takes a lock of INGRESS's own rank), so it registers,
  re-tests the ring once, then parks; `WaitSet::register` clears the wake
  flag first.  A host test injects the sibling's interrupt in the gap —
  RED on the old code, kept (`.planning/phases/09-…/09-05-ETHER-RED.log`).
  Owner: the SMP-03 arch-side plans (05-10/05-12) that wire
  `wake_pending` into `block()`/`wake()`, or a follow-up port/ plan.
  status: acknowledged

# Plan 05-22 (2026-11-26) — residual from the -smp 2 gate proof:

- **aarch64 -smp 2 under HVF (gicv3, -cpu host) has a residual
  fork/exec-load corruption that only real-hardware timing exposes.**
  With the 05-22 fix chain committed (ceb6ecc), the TCG gicv2 -smp 2
  smoke leg is twice-consecutive green and R9_SMP=1 is solid (2/2), but
  the HVF -smp 2 leg passes only ~50% of full smoke runs.  The failure
  signature is always in the fork/exec/exit sweep: either garbage bytes
  on the serial wire right after "init: starting /bin/rc" (a torn
  print/copy — e.g. `sched: switch` interleaved with 8-bit garbage), or
  a stall mid page-in sweep, or (pre-fix-chain) qemu's
  `hvf.c:2447 assert(isv)` — an ISV=0 MMIO write (a wild pointer to a
  device PA).  This is the WINDOWS #49 class (fork-child corruption,
  HVF-timing-exposed, TCG the truth venue) AMPLIFIED by two-CPU fork
  concurrency — the measured rate (~50%/boot over the smoke's ~20 forks)
  is far above #49's hardened residual (~1.8e-5/fork), so it is a NEW
  SMP-specific instance, not the #49 residual itself.  Not fixed here
  (fix-attempt limit): the next slice should start from a pagealloc
  poison-on-free tripwire (the corruption looks like a page reused while
  still referenced) and re-check TextCopy's cross-CPU icache/dcache
  discipline under real HVF.  Owner: the phase's SMP-08 stress gate or a
  dedicated debug session.
  status: FIXED (2026-11-26, commit 339036f, debug session
  aarch64-smp2-hvf-corruption)

  **Root cause (not the pagealloc/icache guesses above — both were
  eliminated):** two kernel-stack ownership violations that only real
  (HVF) interrupt timing exposes on 2 CPUs.  (1) `reschedule()`
  published the preempted proc Ready+enqueued while the CPU still ran on
  its kernel stack, then spent the long `sched: switch` console print
  there (every UART byte is an MMIO exit under HVF): a sibling CPU could
  pop the pid and trap_return into it, taking traps on the same 16 KiB
  kstack — the qemu monitor showed a CPU with SP_EL1 inside the other
  CPU's kstack, both CPUs then spinning in the CONS console lock's MCS
  wait loop (the wire stops mid-line, e.g. `paqfs...s`).  `block()` had
  the same shape (publish Blocked, drop the lock, then swtch).
  (2) `secondary_main` unmasked IRQs before
  `enter_sched_loop_from_boot`, so the sched loop ran interruptible: an
  IRQ between `pick_next`'s `write_curframe(p.frame)` and
  `trap_return`'s reload overwrote PerCpu.cur_frame with an EL1h frame
  from the scheduler stack and the tail restored that instead of the
  picked proc's frame.
  **Fix:** `Proc::on_cpu` (the kstack-ownership token) + the sched
  loop's `release_left_proc` publish step (reschedule parks with swtch
  and the proc becomes pickable only after the CPU is off its kstack);
  `pick_next` refuses an on_cpu proc and carries a debug-build tripwire
  (panics when another CPU's cur_kstack still names the candidate);
  `sched_loop` masks IRQs on entry and `secondary_main` no longer
  unmasks before it; `dispatch_irq` EOIs before `preempt` (which now
  parks the CPU).
  **Verified:** HVF gicv3 -smp 2 smoke 8/8 consecutive (6/6 then 2/2 on
  the committed tree; pre-fix 6/13), TCG gicv2 -smp 2 2/2, R9_SMP=1
  2/2, `cargo xtask check` and `cargo xtask test` green.
  **WINDOWS #12** closed by the same commit.  Follow-up: the x86_64
  twin (05-24/05-25) should adopt the same handoff rule when it gains
  AP bring-up — its reschedule already parks via swtch (14-06), but it
  publishes Ready before the swtch and has no kstack-ownership token, so
  the same class opens the moment a second CPU runs procs there.

# Plan 05-12 (2026-11-26) — residuals for the x86_64 -smp 2 boot proof
# (05-14, Owner Stop 2):

- **x86_64's scheduler carries the 05-22 shape BEFORE its hardening.**
  05-12 ported the 05-10 migration shape (the plan's designated mirror):
  `reschedule()` marks the preempted proc Ready + enqueues it under
  PROC_TABLE and only then swtch'es off its kernel stack, and
  `sched_from_moribund` frees the kstack before the swtch ("nothing
  allocates until the hand-off" — false under a sibling CPU).  The
  05-22-proven fixes (the `on_cpu` kstack-ownership token +
  `release_left_proc` publish-off-the-kstack + the deferred moribund
  reap) are NOT ported: 05-12's verification is compile/clippy/test
  only (x86_64 cannot boot on the aarch64 dev host), and the phase
  assigns the live -smp 2 boot proof to 05-14 (CI TCG + owner KVM).
  05-12 did port the cheap half: `proc::preempt(interrupted_user)` gates
  on the trap frame's ring-3 origin (the stale-current double-run tear
  is closed from the start).  Owner: Plan 05-14 (the x86_64 -smp 2 boot
  proof) — enter with `on_cpu` + `release_left_proc` + the deferred
  reap queued from 05-22's fix list (ceb6ecc) before the stress legs.
  status: fixed (2026-11-26, follow-up commit c9d43c8 — the 339036f +
  665c94e port): x86_64 now has `Proc::on_cpu` set by
  pick_next/activate_first and cleared only by the owning CPU's
  sched-loop `release_left_proc` (owner-scoped via the
  `Mach.current_proc` consume), the park-only `reschedule`, the
  pick_next refusal + `owned_pick_give_up` cycle guard + the
  debug-build tripwire reading `Mach.cur_kstack` cross-CPU (the TSS
  rsp0 is never the witness — it is not retracted on the park), the
  deferred moribund reap (`Mach.moribund_reap` +
  `defer_root_kstack_reap`/`reap_moribund`), the IRQ-masked sched-loop
  entry (`trap::mask_irq` — the dev_churn boot path reached it with
  IF=1), and the EOI-before-preempt `dispatch_irq`.  The
  `sched: switch` marker is emitted from pick_next via
  `Mach.sched_from`.  Verified by compile/clippy/host-test/build only
  (no x86_64 boot on this host): `cargo xtask check`, clippy
  x86-64/q35cpu + aarch64/virtshell, `cargo xtask test`,
  `cargo test -p xtask lintcontract`, all nine q35* config builds — all
  exit 0.  The two new x86_64 host pins run on CI's x86_64 runners
  (the crate harness is x86_64-host-only — the WINDOWS #13/#14
  constraint; their logic passed a standalone extraction run here).
  The live -smp 2 boot proof remains 05-14's (CI TCG + owner KVM).

# Plan 05-14 (2026-11-26) — pre-existing net-smoke failure found during
# the aarch64 quick pass:

- **aarch64 net-smoke panics during bss page-in, at both -smp 1 and
  -smp 2.**  `nix run .#boot-r9-net-smoke` (HVF, default -smp 2) and
  `R9_SMP=1 nix run .#boot-r9-net-smoke` both fail with an identical
  truncated panic (`panicked at`) after the bss page-in sweep.  The
  panic is NOT SMP-related (identical at both CPU counts) and NOT caused
  by 05-14's changes (x86_64 gate scripts + CI YAML only).  The network
  stack files (devip/*, netif.rs) were converted to SMP-safe locking in
  05-08; this may be a regression from that conversion or a pre-existing
  issue that predates Phase 5.  All other aarch64 quick pass items
  (smoke, cpu, tier-1 HVF+TCG, xtask test, all clippy legs) pass green.
  Owner: needs a debug session to capture the full panic message (the
  truncated console output hides the source location).
  status: FIXED (debug session aarch64-net-smoke-regression, c42a66f)

  **Resolution (2026-11-26).**  The truncation was a harness artifact,
  not the console: the expect driver's `expect_before` matches `panic`
  on the first chunk and kills qemu's group, so the capture stops after
  `panicked at `.  A raw-pty QEMU drive of the same ELF printed the full
  message:

    smp: LOCK RANK VIOLATION on cpu 0: holds "netif_ingress" (rank 90);
    requested "heap_alloc" (rank 80)

  Root cause: `netif::conv_alloc` built the FrameStore with the NetIrq-
  ranked INGRESS lock held, `conv_close` rebuilt the free stack with a
  freshly collected Vec under the same lock, and `FrameStore::push`
  grew a zero-capacity VecDeque from the rx IRQ retire.  INGRESS (90)
  sits above HeapAlloc (80) and the rank table forbids allocation
  under it.  The violation was latent until 66a3548 added
  `smp::register_port_smp()` to main9, which made the rank checker
  live; every net-smoke ether bind then panicked.  (05-09/05-10 are
  clean — a cdd4e61 probe with only kernel.ld applied passes.)

  Fix c42a66f: allocate the store before taking INGRESS (NETIF, the
  unranked lifecycle lock, is held throughout), reset the free stack in
  place, and preallocate the queue so `push` never grows; `push` now
  debug-asserts the no-alloc contract.  Verified: `R9_ACCEL=tcg nix run
  .#boot-r9-net-smoke` x3 PASS, `R9_SMP=1` PASS, a genuine -smp 1 net
  smoke PASS, `nix run .#boot-r9-smoke` (HVF) PASS, `cargo xtask check`
  + `cargo xtask test` green.

# Debug session aarch64-palloc-evictor (2026-11-27) — residual:

- **x86_64 mem-pressure live leg is unvalidated after the criterion
  change.**  Both drivers now report `pinned_skipped` without asserting it
  (the 05-21 structural finding; pinning is proven host-side by
  `pagecache::pinned_cached_page_is_skipped_until_unpinned`).  The aarch64
  gate is green 3x HVF + 1x TCG with a bounded `hseq 1 44000 | hsort`
  burst, but the x86_64 driver still uses the original exec-churn workload,
  which never exhausted the 8 MiB pool on aarch64 — so its
  `dropped_text > 0` / `dropped_data > 0` stages may still be red until it
  gets the same bounded-burst treatment and a Linux TCG/KVM run (WINDOWS
  #21).  Owner: the x86_64 live-leg slice.
  status: acknowledged

# CI's quick-gate-tcg at three cores (2026-12-06) — the semaphores' two
# defects, read out of a held guest:

- **`semacquire` took its unit with a load, a test and a store, and
  `semrelease` added the same way — where the donor's `canacquire` is a
  `cmpswap` loop and its release a cmpswap add — and `sem_wake` skipped a
  waiter that had not slept yet.**  The shape: CI's `quick-gate-tcg` red
  at `GATE-FAIL rio-not-serving`, four runs of nineteen with the gate
  pinned to cores 0-2 under TCG, never at other pins or under KVM; in
  the captures rio dead with a user fault in the C library's pool
  (`listdelete` on a block whose links are its own poison), or no word
  from rio at all.  A held guest — a scratch kernel parking the faulting
  CPU in the fault path, the guest read through the gdb stub — showed the
  six processes of rio's family mapping the same frames on all 53 pages
  of the data and the heap, the pool's lock at one holder with a spare
  unit in its semaphore, and the block it was asked to unlink lying
  inside a thread's live stack: one memory, and two threads inside the
  pool.  The mechanism (the donor is Harvey's `sys/src/9/port/sysproc.c`:
  "the value is only accessed with cmpswap"): two processors in the
  kernel together, a releaser back for its word at once and the process
  its release just woke, read one unit and both answer 1; the lock stands
  open for good, every later `lock()` passing while another process is
  inside.  The second half, seen standing alone once the first was fixed:
  the wake consumes the registrations it picks and then looked only for
  Blocked processes, so a waiter picked between its failed attempt and
  its `sched()` slept for good, the unit beside it in the word — and a
  word's last release meeting such a waiter leaves rio never posting its
  service.  The kernel's other wakers (`cons_input_wake`,
  `tick_timeouts`, `rendez_wake`) call `wake_locked` whatever the state,
  as `sem_wake`'s own comment promised.  The same lines on aarch64.
  Fix: the branch `sem-cas` (`274f268` the compare-and-swap and the atomic add, `7f59f71` the wake and its unit test, `9df00c3` `semrace` and the std gate's leg, `b0c6823` the audit's delta and two comments),
  cut from `main` at `d0b30d2` — landed on `main` 2026-12-06 at the
  owner's word, as `0cdf007` the compare-and-swap and the atomic add, `687d9a9` the wake and its unit test, `d3862f8` `semrace` and the std gate's leg and `17c7017` the audit's delta; shown first as one diff for it
  (`05-SEMAPHORE-DIFF.patch`).
  Pinned first: `semrace`, a raw program — four processes on one
  semaphore word and three counts (the word, who is inside, that
  everyone finished) — on `main`'s kernel four runs of four red under
  the same pin and load (`overlap 954`; three times `word 1` with a
  process never finishing), with the first fix alone the counts exact
  and a process left asleep three runs of three, and with both thirteen
  of thirteen green; the unit test
  `sem_wake_flags_a_waiter_that_has_not_slept_yet` is red with the old
  condition.  CI's own command at cores 0-2 under TCG on the branch:
  16 of 16 green (207 to 230 s each) (four of nineteen red on `main`'s kernel in the same
  shape).  Verified from a clean worktree at `9df00c3`, the tip's code (`b0c6823` on it is docs and two comments) — the host suite 1600 passed, CI's quick gate under KVM green, the std gate's 203 stages under TCG green.
  Owner: the word given (2026-12-06).  aarch64 carries both lines with no test
  of its own (its host tests build no process, and the arm64 image has
  no std examples); its kernel builds and its host tests pass on both
  cfg legs.
  status: FIXED — on `main` 2026-12-06 at the owner's word, the branch's four commits re-based onto it;
  the final tip verified from a clean worktree (CI's own command at cores 0-2 under TCG 8 of 8 green (four at cores 0-2 and four at cores 3-5, 211 to 227 s each), the std
  gate's 207 stages under KVM and TCG with `semrace`'s counts exact in each)

# `docs/upstream_backport_plan.md`, Initiative 2 as the tree has it (2026-12-06) — the process
# name's bound on both architectures, and a `ps` line that costs no heap traffic:

- **aarch64's process name was still Plan 9's `[u8; 28]`, cut at 27 characters, where x86_64 had
  held the path bound since 2026-11-27 (`5f0b9c5`); the cut past the bound was a byte cut on both;
  and every `ps` line cloned the name and the arguments.**
  The plan (the owner's, untracked) would have inlined `KStr<32>` in place of the name — 31
  characters — on both.  The owner's two words took it otherwise: "I do not want names to go back
  to 31 characters, so take the adapted version instead for initiative 2", and "for initiative 2,
  ensure that both x86_64 and aarch64 both have 16 KiB bound, replacing aarch64's current plan 9
  fixed field implementation making both architectures consistent".  SCALE-02's "a process name is
  not cut at 27 bytes" (2026-11-27) had held on x86_64 alone: its leg named no process past 27
  characters.  A byte cut at the bound left the first byte of a straddling character behind, the
  name was no longer UTF-8 from there, and `name_str()` answered "?" for the whole of it — seen by
  the pin alone; no gate has met a name of 16 KiB.  A `#p/N/status` file's stat allocated eight
  times: the arch side's hook cloned the name and the arguments into a `ProcInfo`, the line built
  a decimal vector for each of the two priorities and grew four times, only for its length to be
  taken; a read built it all again.
  Fix: the branch `proc-names-parity`, five commits over `main` at `1db2f52` — `bc2b607` the
  name pins, red first; `b03a06d` aarch64's name a `Vec<u8>` under `KNAMELEN =
  port::namec::PATHMAX`, x86_64's `name_str()` at its four NUL scans and `floor_char_boundary` at
  the cut on both; `7eaf04a` the `ps` line's pin, red first, with the contract it must keep
  (the whole at any offset, EOF, the streaming offset, a missing pid) green before it in the same
  test; `7275289` devproc's info hook lending the name and the arguments as slices good only
  inside the call (`ProcInfoHook`; the arch side holds its table meanwhile) and `status` and
  `args` served part by part into the caller's buffer — a stat counts the parts, a read copies
  them, the decimal a twenty-byte stack buffer; `44719de` HowItWorks.  None of it on `main`: the
  diff is `05-PROC-NAMES-DIFF.patch` for the owner's word.
  Measured, as the plan asked before anything is built around the fork's allocation (a scratch
  host test with a counting allocator around `rfork_clone`, not committed): the name is one
  allocation of its length — 8 bytes for a two-byte name, then 64, 1,024, 4,096 and 16,384 — and
  a bare fork makes eleven allocations whatever the name; 44,804 bytes for a 64-byte name, of
  which the name is 64 (16,384 of 61,124 at the bound).  Nothing is built around it.
  Verified from a clean worktree at `44719de`: every commit built for both architectures (x86_64
  default and q35cpu, aarch64 virtshell and virt, with `main`'s warning counts); `cargo xtask
  check` green; the host suite 1,613 passed, 0 failed, 4 ignored (`main`: 1,611); aarch64's host
  tests 112 and 128 under the two cfg legs (`main`: 109 and 125); clippy's warning sets
  `main`'s in all four kernel configurations; rustfmt's drift counts unchanged.  Under KVM on
  x86_64: CI's quick gate (202 s), the std gate's 207 stages (103 s; 173 s under TCG),
  `cargo xtask boot-test --arch x86-64 --config q35cpu` (q35 at `-smp 2`), and the smoke,
  net-smoke, auth, tier1, services, mem-pressure, churn and stress gates.  aarch64: the smoke,
  net-smoke, cpu, tier1 and mem-pressure gates.
  Also found: `cargo xtask boot-test` with the default configurations is red on `main` and on the
  branch alike — x86_64's default kernel never prints the first phases' discovery markers (ticks
  alone to the budget's end), and aarch64 has no profile that boots a dev_exec kernel (the
  default captures nothing; virtshell panics "config carries no initrd image", its image being
  delivered Harvey-side).  The plan names `boot-test` among its gates; the q35cpu form is the one
  that can be met today.
  Owner: the two words of 2026-12-06 above, and the word that landed it (2026-12-06, "land any completed work from the three backport branches into main so we don't strand any efforts").
  status: FIXED — on `main` 2026-12-06 at the owner's word, the branch's five commits onto the published
  tip as `724f12a`..`95c98b2` (patch-ids equal); the landing's tip verified from a clean worktree (every commit built four
  ways, clippy's sets `main`'s, the host suite 1,613 passed, 0 failed, 4 ignored, the quick gate and the std gate under KVM and TCG, the
  thirteen flake gates); not pushed

# `docs/upstream_backport_plan.md`, Initiative 1 as the tree has it (2026-12-06) — the console's two
# print paths, `print!` for a thread and `iprint!` for an interrupt handler:

- **one console lock served a thread's `print!` and an interrupt handler's print alike.**  The plan
  (the owner's, untracked) would split `PRINTLOCK` from `IPRINTLOCK` upstream's way; as the tree
  had it, the whole-call lock of the two-CPU fix was taken by every `println!` — a thread's and an
  interrupt handler's (the tick's line in a `not(dev_exec)` kernel, the unhandled-IRQ line, a
  wedge's dump, the panic handler's) — and a handler interrupting the lock's holder waited for a
  lock its owner could not come back to release.  Shown in real guests by a scratch kernel, never
  committed (a handler printing inside a print): x86_64 q35cpu at `-smp 2` under KVM ended the
  wire at `scratch: before the boom ` (55 bytes) through `println!`, and the panic's own lines
  came out through `iprint!` (130 bytes); aarch64 virt at `-smp 2` under TCG, 558 against 634
  bytes.  No gate has met it: `virtio-net: link` never appears in a capture, and no `iprint` fires
  in a dev_exec gate's normal operation.  Observed: a wedged console, never corruption.
  Fix: the branch `console-iprint`, six commits over `main` at `1db2f52` — `9705013` the console's
  pins, red first (a report is not silenced by a print in progress, four printers do not
  interleave, the interrupt path masks interrupts for its whole length and tries its lock once
  without a clock or for at most 100 ms with one, a print in an interrupt handler panics, a
  nested handler is left when the outermost one returns); `847b8eb` the two paths —
  `port/src/console.rs`: `PRINTLOCK` for thread context, held across the whole formatted call;
  `IPRINTLOCK` for interrupt, exception-dump and panic context, only ever tried, and printed
  under when it is not had; a depth of interrupt context per CPU (`enter_interrupt` and
  `leave_interrupt`) and `printlock()` refusing it; a clock each architecture sets
  (`ConsoleClock`: the TSC and the counter timer); the device cut to its qid (`devcons.rs`), and
  the call sites of the three architectures moved — `1ac845a` x86_64's handler marked and its
  IRQ-context lines through `iprint!` (the panic handler's and the exception dump's too);
  `26a2bcd` aarch64's; `517dbd0` riscv64's panic handler; `6b18f02` HowItWorks and UNSAFE-AUDIT's
  Console delta (318 unsafe tokens over 28 kernel files on each side, every file as it was).  A
  decision kept: a print in the scheduler's continuation (`sched: switch`, a wedge's dump) stays
  `print!` — it runs past `leave_interrupt()`, on the scheduler's stack, a thread's to the
  tripwire.
  Verified twice over, each pass from the tip `6b18f02`: every commit built four ways (24 of 24);
  `cargo xtask check`; clippy's warning sets `main`'s in all four kernel configurations; rustfmt's
  drift counts unchanged; the host suite 1,618 passed, 0 failed, 4 ignored (`main`: 1,611, the
  seven pins' difference); aarch64's host tests 109 and 125 (`main`'s); `boot-test --config
  q35cpu` and `--config virtpanic`; CI's quick gate under KVM and TCG (179 s and 182 s; 179 s and
  185 s); the std gate under KVM and TCG (183 s and 201 s; 112 s and 203 s); and the thirteen
  flake gates (x86_64's smoke, net-smoke, auth, tier1, services, mem-pressure, churn, stress;
  aarch64's smoke, net-smoke, cpu, tier1, mem-pressure), in each pass.
  Not done: the `tick N` lines were not seen through the IRQ path's `iprint` in a boot-test
  capture (the default x86_64 profile is red on `main`, the entry above; q35cpu is a dev_exec
  kernel).
  Owner: the word of 2026-12-06 that asked for the plan, and the word that landed it (2026-12-06, "land any completed work from the three backport branches into main so we don't strand any efforts").
  status: FIXED — on `main` 2026-12-06 at the owner's word, the branch's six commits onto the name landing's
  tip as `4553d98`..`ab2dcfb` (patch-ids equal); the landing's tip verified from a clean worktree (every commit built four
  ways, clippy's sets the tip it went onto's, the host suite 1,620 passed, 0 failed, 4 ignored, the quick gate and the std gate under KVM
  and TCG, the thirteen flake gates); not pushed; the diff shown was `05-CONSOLE-IPRINT-DIFF.patch` (29
  files, +856 and −195)

# `docs/upstream_backport_plan.md`, Initiative 3 as the tree has it (2026-12-06) — the
# host-testable userland: `cmdlib`, the `test-user` leg, and `wc` as the first port:

- **the layout is the tree's, not the plan's**: no `user/` crate — each program is a workspace
  of its own under `sys/src/libstd_r9/examples/` (a std crate is never a member of the kernel's
  workspace, whose sweeps compile every member with the kernel's target spec), its core
  `src/lib.rs` and its shell `src/main.rs`.  Built on the branch `user-cmdlib`, six commits over
  `main` at `08f67dd`: `58a8c85` the cores' pins and the `test-user` leg of `cargo xtask test`,
  red first on stubs; `445602c` the cores — `cmdlib` (`ArgParser` over `ARGBEGIN`, `ARGF` and
  `EARGF`; `tokenize`; `quote` and `quote_rc`, each pinned against Harvey's C: 21 pins, 0.00 s)
  and `rhello::run` (8 pins); then four findings, each red first:
- **the std entry dropped what `main` returned.**  `_start` calls the C `main` rustc generates,
  and its fallthrough was `exits(nil)` under a comment that `main` never returns — never true on
  the locked toolchain, where `std::rt::lang_start_internal` RETURNS the code.  A program whose
  `main` returned exited with the empty message, whatever it returned: a failing command read as
  success to rc.  No program had met it since `09-01` — each exited through `process::exit` —
  until rhello was split into a core and a shell that returns the core's `ExitCode`:
  `/bin/rhello 7` went out with `""`, the std gate's `rhello-code-exited` red.  Observed: a wrong
  status, never corruption.  Fixed in the overlay's entry (`87d82cb`: the code to
  `r9_main_returned`, which hands it to `os::exit`; one `unsafe` attribute, no unsafe operation;
  UNSAFE-AUDIT's entry delta).  Green: the std gate under KVM twice and TCG twice, and `wc`'s two
  failing exits (`"1"`) reaching rc's `$status`.
- **a port's shell was under no unit test.**  The leg ran `cargo test --lib` alone; `wc`'s shell
  as first written did not compile — twice (`io::File` is `fs::File`; `writeln!` needs `Write`)
  — while its 14 pins were green, and an image build found it.  The leg now builds each listed
  shell for the host (`cargo build --bin`; `USER_SHELLS`), its red shown on that shell.
- **the chain image's provenance refused `wc` as a new member**: the Harvey tree has
  `amd64/bin/wc`, though the chain image never staged it (the images that use one — `net`,
  `smpstress`, `services` — are other manifests).  It stands in (`replaces`), and the assembler
  now builds a stand-in under `target/std/` before the bake as it builds a new member
  (`3b97ae3`; `std_programs` built new members alone, so on a clean tree the stand-in's artifact
  was missing where the provenance check reads its bytes).  The chain image gains a `wc` and no
  gate's `wc` changes.
- **`cargo rustc … -- -Clink-arg` refuses extra arguments for a library and a binary** — the
  first std gate run with rhello split failed at the image's assembly; the build names the
  binary (`fd560e8`).
- **`wc`'s counts are Harvey's own, read off the C.**  The first draft's rule — one bad rune a
  byte — was a misreading of one line of `bgetrune.c`: `chartorune` answers Runeerror consuming
  one byte, but `Bgetrune` then "pushes back nothing" — the lead says how long a sequence is and
  those bytes are taken whether they spell a rune or not, so a sequence that spells none is ONE
  bad rune, and a sequence the input ends inside is nothing.  A space is `isspacerune`'s
  (Unicode 6.2.0's tables: two characters more than today's white space, U+180E and U+FEFF);
  the report is the C's `line + 1`; a file that cannot be opened is `perror`'s line.  Checked
  against an oracle of Harvey's own `wc`, `Bgetrune`, `chartorune`, `fullrune`, `isspacerune`
  with its table and `_runebsearch`, copied verbatim out of the sources and compiled for the
  host (scratch, not in the tree): the Rust `count` and the C's over 1,546,149 inputs — every
  scalar value between two letters, every lead byte before chosen followings, every pair of
  bytes, 400,000 random — with no difference.
- **also found, not fixed: `cargo xtask image --arch x86-64 --image chain --compare-reference` is
  red on `main`** by one member — `added: amd64/bin/ramfs`, staged by plan 09-07 (`68df1f0`,
  2026-12-04) after D-29's reference bake was baked; the bake's `chain.members` has no ramfs.
  Not this branch's: `wc` is reported among the fifteen r9-built members, no difference of its
  own.  (The reference bake was not realised on this host; it is now.)
  Verified: each of the four commits `cargo xtask check` and xtask's tests in turn (290, 290,
  290, 291 passed); at the tip's tree, before the commits, the std gate under KVM twice and TCG
  twice (227 stages each, twenty of them `wc`'s), `boot-test --config q35cpu` twice and the quick
  gate under KVM; from a clean worktree at `d9f3acd` the host suite 1,664 passed, 0 failed, 4
  ignored (`main`: 1,611; the test-user leg last: `cmdlib` 21 pins, `rhello` 8 with its shell
  built, `wc` 14 with its shell built), the std gate's 227 stages under KVM and the quick gate
  under TCG.  The tip is `7386ffd` — `d9f3acd`'s commit with its message alone amended (one
  sentence of clippy's result made exact), the tree the same.  clippy's diagnostics on xtask
  `main`'s (39 and 39; none new — the four in `image.rs` are `main`'s own); rustfmt's drift
  counts `main`'s in the two xtask files that had some (`image.rs` 59 and 59, `std_build.rs` 5
  and 5).
  No kernel file is on the branch (21 files: `xtask/`, the examples, the overlay's entry, the std
  gate's driver, HowItWorks and UNSAFE-AUDIT), so there is no patch file:
  `git diff main...user-cmdlib`.
  Owner: the word of 2026-12-06 that asked for the plan, and the word that landed it (2026-12-06, "land any completed work from the three backport branches into main so we don't strand any efforts").
  status: FIXED — on `main` 2026-12-06 at the owner's word, the branch's six commits onto the console
  landing's tip as `7530ed8`..`4720e9d` (patch-ids equal); the landing's tip verified from a clean worktree (every commit
  built four ways, the host suite 1,673 passed, 0 failed, 4 ignored with the test-user leg last (`cmdlib` 21, `rhello` 8, `wc` 14; the shells of `rhello` and `wc` built for the host),
  the std gate's 227 stages under KVM twice (179 s and 131 s) and TCG twice (215 s and 212 s), twenty of them `wc`'s in each, the quick gate under KVM and TCG, the thirteen flake gates); not pushed.
  Its `--compare-reference` finding stays open.
