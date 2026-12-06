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
