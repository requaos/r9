# Owner Stop 4 — Phase 5, Guide Phase 3 (held 2026-11-29)

**What a stop is (05-CONTEXT.md):** D-30 — the `port/src` diff-first rule is
waived for this phase; the owner reviews the cumulative `port/src` diff at
each stop and before any push.  D-32 — each stop presents the cumulative
`port/src` diff, the gate evidence, and any push for approval.  D-33 — at stops
2, 3 and 4 the SMP and stress gates also run under KVM on the owner's x86_64
Linux host.  D-35 — the requirements and the roadmap were amended before
planning so verification can check the additions.

This is the phase-end stop.  The nine commits below are on `origin/main`
since 2026-11-29 15:10 (a push from this clone by no command of the agent's;
the owner's instruction that followed asked that all this work be on `main`
and pushed); the phase is complete when the owner says so.

## Where `main` is

- `origin/main` is `307f63e` — the nine commits below, pushed 2026-11-29,
  then the two that CI's runs on them led to: `7017245`, a guess from the
  timing (wrong), and `307f63e`, the large-memory gate reading its host.
  Before them: `8dc32e9`, CI green on it (2026-11-29: `xtask` 10 of 10,
  `gates` 13 of 13).  CI: section 4.
- The records commit follows them.

| Commit | What |
|---|---|
| `1c4dca0` | feat(gates): the x86_64 large-memory legs |
| `fc6c9c3` | fix(ds,port): the frame pools take their size from the RAM's ranges, not its frames |
| `b36d555` | feat(x86_64): device memory is mapped wherever the firmware places it |
| `b18cbef` | feat(ds,port,x86_64): the highest frames can be handed out first, and every one is reached above 4 GiB |
| `9fe4454` | feat(x86_64): the kernel reads the IOMMU the firmware reports, and says whether it is translating |
| `1403c60` | feat(x86_64,gates): the ISO boots by EFI, and the kernel says how it was booted |
| `912a420` | fix(port): the lock is reached through a shared reference, and a guard holds the data as a pointer |
| `23b863f` | feat(port,ds,x86_64): the kernel heap grows from the frame allocator |
| `5246d5a` | fix(x86_64): the network stack's clock ran ten times slow (found by Phase 6's research; `timer::millis`) |
| `7017245` | fix(gates): the large-memory gate's 1 GiB load gets a limit of its own — a guess from a failure's timing, wrong (section 4) |
| `307f63e` | fix(gates): the large-memory gate reads its host, and CI runs its boot leg (section 4) |
| (records) | docs(planning): the scale closure's records, the fourth stop's package, and Phase 6's research, context and decisions |

Each carries its own tests and its verification in its message.

The old `stash@{0}` (the large-memory legs' `R9_MEM`/`R9_MEM_PATH` edits,
stashed 2026-11-28) was compared line by line with `main` on 2026-11-29:
all 36 lines it adds are there (`1c4dca0`), so it was dropped (its commit
is `e10f143`, recoverable until `git gc` prunes it).

## 1. The cumulative `port/src` diff

Phase 5's base is `54e8c10` (Phase 4's last fix).  `git diff 54e8c10..HEAD --
port/src` is 61 files, about 41,800 lines added, of which most is new code.
The guide below groups it by what it is; the order is the order I would read
it in, by where the risk is.

```
git diff --stat 54e8c10..HEAD -- port/src            # the shape
git diff 54e8c10..HEAD -- port/src/globalalloc.rs    # one group at a time
```

### A. The floor — the four modules allowed to hold `unsafe` (review first)

| File | Unsafe now | What changed in Phase 5 |
|---|---|---|
| `globalalloc.rs` (+411) | 11 blocks + impls, 7 fns | The GlobalAlloc shim under `IrqSpinLock` at rank 80; the non-allocating census snapshot; the side table's chunk storage, the extent supplier and the growth path (2026-11-29) |
| `mcslock.rs` (+676 −16) | 26 blocks | MCS queues, `Lock`, `IrqSpinLock`, `BusyCell`, `OnceStatic`, the rank assertions; the two guards hold the data as a pointer (2026-11-29, the Miri fix) |
| `devip/waker.rs` (+123) | 2 blocks, 4 fns | The smoltcp waker bridge (plan 08-02's piece, landed here) |
| `framestore.rs` (+526, new) | 1 block, `pub unsafe trait Frames` | The frame-backed TPHT store — the fourth floor module by the owner's decision of 2026-11-28 |

### B. The memory model

| File | What |
|---|---|
| `palloc.rs` (+1310) | The Roaring frame pools: managed set, clean/dirty/active/pinned, pin counts as a map, absolute targets, `refill_clean_batch` with the lock released around zeroing, `take_run`, the high-first order, the per-cpu "inside" count |
| `allocator.rs` (+619 −263), `allocator_tests.rs` (+414, new) | QuickFit over extents with a side table in chunks; `#[forbid(unsafe_code)]` |
| `pagecache.rs` (+1579) | The image page cache on the growing TPHT, the reverse map, `evict_one`/`claim`/`insert_or_claim` |
| `proclog.rs` (+876, new) | The per-process mapping log over the store |
| `bitmapalloc.rs`, `superpage.rs`, `paqfs.rs` | small |

### C. Two CPUs

| File | What |
|---|---|
| `smp.rs` (+1101) | The port SMP surface: per-cpu identity, the ranked-lock checker, the watchdog, shootdown requests, `LockRank` |
| `sched.rs` (+454) | Per-cpu run queues, stealing, `pick_next`'s tripwires |
| `devcons.rs` (+1636 −9) | Whole-line console lock, the rank-100 console leaf, the bootconf seed hooks, `#c/sysstat` |

### D. 9P and the FidTable — `chan.rs`, `chan/{msg,tlv,wire,transport}.rs`,
`fid.rs`, `aead_loop.rs`, `devssl.rs`, `hmacsha1.rs`, `rc4.rs`, `devip/waker.rs`

The transport, the TLV wire, the sharded generational slab, the in-kernel
`9P2000.aead` loopback (`#M`, a coroutine server), the SSL device.

### E. The network — `devip.rs`, `devip/{proto,conv,ipifc,stack,arp,route,
medium,netlog,phyadapt}.rs`, `devip_tests.rs`, `netif.rs`, `devether.rs`,
`virtio.rs`, and their tests

The IPv4/IPv6 stack under the ranked locks, the conversations, the ether
driver surface, the shared virtio code (the queue addresses 64 bits wide).

### F. Device servers and the name space — `devmnt.rs`, `devpipe.rs`,
`devenv.rs`, `devcap.rs`, `devdup.rs`, `devsrv.rs`, `devproc.rs`, `devroot.rs`,
`pgrp.rs`, `rendez.rs`, `fdgrp.rs`, `namec.rs`, `rfork.rs`, `fdt.rs`, `dat.rs`,
`lib.rs`

### What was checked, and how

- **Host:** `cargo xtask check`, `cargo xtask clippy` (every config; the
  workspace lint denies an undocumented `unsafe` block), `cargo xtask test`
  (1375 tests) on the final code; the aarch64 crate's host tests under qemu
  (74 and 90 at the two cfg legs).
- **Miri** (`-Zmiri-many-seeds`, three seeds unless said): every `port` module
  that takes the locks — mcslock (5 tests), proclog (14), pagecache (18, two
  hours), sched (4), smp, palloc (20) — and the heap growth's own: the
  allocator tests on four seeds, the frame allocator's on two.  Two tests are
  not run under Miri, each with its reason on the attribute (a wall-clock
  bound; a test that did not terminate).  The crypto modules are not run under
  Miri (one test ran 26 minutes).  In `ds`, the closure's own bitmap tests,
  one test and one seed at a time: `last_is_the_model_s_largest` on three
  seeds (190, 182, 179 s), `last_finds_the_top_in_each_container_form` on
  three (28, 26, 23 s) and `a_whole_chunk_is_one_run_and_fragmentation_is_bounded`
  on one (430 s) are clean.  `the_first_run_clear_of_two_sets_matches_the_model`
  is not under Miri — its first seed ran 83 minutes without finishing — and
  the module's other tests were not run under Miri in this closure (a
  whole-module run earlier passed seven tests on its first seed and was
  stopped on an oracle-driven test's second).  A run of six seeds in
  parallel, five of them beside a full gate run, had been terminated at 27
  minutes with no seed past its first test: no result, though the wrapper
  around it exited 0.
- **A rare failure found by looping:** the port test binary run 40 times on
  four cores met a growing-table defect once in forty (CI's `tests` job found
  it first); fixed in `8dc32e9`, then 300 runs clean.

## 2. UNSAFE-AUDIT.md

The audit's reconciliation carries a dated delta for every change of the
surface; Phase 5's are "Evictor delta", "TPHT mapping log delta", "Frame-backed
TPHT delta" and "Scale-closure delta" (all 2026-11-28/29).  The counts now:

| | Blocks + impls | Unsafe fns | Floor? |
|---|---|---|---|
| `port/src/globalalloc.rs` | 11 | 7 | yes (named) |
| `port/src/mcslock.rs` | 26 | 0 | yes (named) |
| `port/src/devip/waker.rs` | 2 | 4 | yes (named) |
| `port/src/framestore.rs` | 1 | — (`pub unsafe trait Frames`) | yes — the owner's decision of 2026-11-28 |
| every other `port/src` file (60 of the 64) | 0 | 0 | `#[forbid(unsafe_code)]` on its `mod` line in `lib.rs`, which forbids the whole subtree below it |
| `ds/src/tpht` | 2 | 0 | the one `ds/` module allowed (the other reserved one is empty) |
| `crypto/` | 0 | 0 | crate-level forbid |

No fifth floor module was added; nothing in the scale closure needed an
owner approval the record does not already hold.

## 3. Gate evidence

### Under KVM on this host (the owner's x86_64 Linux machine, an i7-1260P:
two real cores and real AVX2) — `5246d5a`, the pushed tip

| Gate | Result | Seconds |
|---|---|---|
| `boot-r9-smoke-x64` | all stages pass | 25 |
| `boot-r9-tier1-x64` | all stages pass | 8 |
| `boot-r9-churn-x64` | all stages pass | 9 |
| `boot-r9-services-x64` | all stages pass | 25 |
| `boot-r9-net-smoke-x64` | all stages pass | 12 |
| `boot-r9-net-soak-x64` | not runnable here — the tap venue (it needs root); it refuses a slirp venue by contract, before any boot | 5 |
| `boot-r9-auth-x64` | all stages pass | 8 |
| `boot-r9-smp-stress-x64` | all stages pass | 8 |
| `boot-r9-mem-pressure-x64` | all stages pass | 7 |
| `boot-r9-net-smoke-high-bar-x64` | all stages pass | 12 |
| `boot-r9-net-smoke-high-frames-x64` | all stages pass | 13 |
| `boot-r9-net-smoke-iommu-x64` | all stages pass | 14 |
| `boot-r9-net-smoke-uefi-x64` | all stages pass | 14 |
| `boot-r9-net-smoke-heap-growth-x64` | all stages pass | 13 |
| `boot-r9-large-memory-x64` | all stages pass | 26 |

Every gate CI runs for x86_64 and the six added by this closure.  The
four-size series of the large-memory gate (`R9_MEM_SIZES="8G 32G 100G 128G"`)
passed on the closure's first commits, in 123 s; the run above is the 8G
default, which is what CI runs under TCG.  The first gate's 25 s includes
the kernel's rebuild; the rest find it built.

### Under TCG here, as CI runs them — `5246d5a`, nothing else on the machine

| Gate | Result | Seconds |
|---|---|---|
| `boot-r9-net-smoke-high-bar-x64` | all stages pass | 11 |
| `boot-r9-net-smoke-high-frames-x64` | all stages pass | 12 |
| `boot-r9-net-smoke-iommu-x64` | all stages pass | 11 |
| `boot-r9-net-smoke-uefi-x64` | all stages pass | 13 |
| `boot-r9-net-smoke-heap-growth-x64` | all stages pass | 12 |
| `boot-r9-large-memory-x64` | all stages pass | 193 |
| `boot-r9-net-smoke-x64` | all stages pass | 12 |
| `boot-r9-smoke-x64` (`R9_SMP=1`, the single-CPU leg) | all stages pass | 26 |

An earlier full run of this set was made while a Miri run held four to five
of the sixteen cores: every leg passed, and three took far longer (UEFI 93 s,
heap-growth 88 s, large-memory 299 s).  The table is the same set rerun
with the machine to itself; the first run of the set, also beside Miri, had
large-memory at 245 s.

The large-memory gate changed after these runs (`307f63e`): it reads its
host and backs each guest with memory or a sparse file by rule, and CI
runs the 8G boot leg only.  With that, on this host: the default run — 8G
on memory, with the load — passes in 60 s; the four-size series (8G on
memory, then 32G, 100G and 128G on sparse files) passes in 73 s, the heap
cursor within 180 KiB; CI's command passes the boot leg in 3 s, on all
sixteen cores and pinned to two; a simulated host with 5 GiB available is
refused before any boot with the load, and backs the boot leg with a
sparse file without it (`target/ap-debug/host-rule.txt`).

The one CI leg not run here is the smoke's AVX2-model leg
(`boot-r9-smoke-x64-avx2-tcg`): the kernel path it exercises, the SIMD set
kernels, is unchanged by the closure.

### aarch64

Under TCG here (`R9_ACCEL=tcg`), `5246d5a`:

| Gate | Result | Seconds |
|---|---|---|
| `boot-r9-smoke` | all stages pass | 46 |
| `boot-r9-tier1` | all stages pass | 19 |
| `boot-r9-net-smoke` | all stages pass | 17 |
| `boot-r9-cpu` | all stages pass | 45 |
| `boot-r9-smp-stress` | all stages pass | 11 |
| `boot-r9-mem-pressure` | all stages pass | 11 |

**The HVF series is the owner's Mac's and has
not been run on this code.**  The standing rule for an aarch64 kernel byte
change: the quick pass (tier-1 on HVF and TCG; smoke, net-smoke, cpu once on
HVF); plan 21 asks for smp-stress and mem-pressure twice consecutively under
HVF and under TCG.  The kernel changed in this closure: `port` (the lock, the
heap, the frame pools, the bitmap), so the quick pass is due.

```
nix run .#boot-r9-tier1
nix run .#boot-r9-smoke
nix run .#boot-r9-net-smoke
nix run .#boot-r9-cpu
nix run .#boot-r9-smp-stress && nix run .#boot-r9-smp-stress
nix run .#boot-r9-mem-pressure && nix run .#boot-r9-mem-pressure
```

### Known flakes (unchanged by this work)

- The aarch64 net-smoke leg under TCG fails about 3 times in 100 (WINDOWS
  ledger); it passed on each of the three full runs today.
- At 100G and 128G the early boot line `palloc: managed_frames=… low_water=…`
  sometimes reaches the serial console with characters missing (`low_water=4`,
  `40`, `409`).  Seen at the first boot of a sparse-file-backed guest; the
  cause was not established (characters lost on the wire or in the console
  path — the kernel's own line is whole in its buffer).  It has not failed
  the gate: the driver reads the line from the capture, and in the four-size
  series run several times the line was whole each time the gate judged it.
  Seen once at 8G too (2026-11-29, under KVM, in the first run that backed
  the guest with plain memory: `low_water=4` in the driver's summary).
  Worth a look if a 100G+ boot ever fails on that line.

## 4. CI

The first CI run of this closure, on `5246d5a` (the nine commits, pushed
2026-11-29 15:10):

- `xtask`, run 46304954374: **10 of 10** — lint, the five build jobs,
  `boot-test-x86-64`, `tests` (the host suite), `test-aarch64-host`.
- `gates`, run 46304954501: **18 of 19**.  Green: the thirteen jobs the
  workflow had, and five of the six this closure adds
  (`boot-r9-net-smoke-high-bar-x64`, `-net-smoke-high-frames-x64`,
  `-net-smoke-iommu-x64`, `-net-smoke-uefi-x64`,
  `-net-smoke-heap-growth-x64`), all TCG on the runner.  **Red:
  `boot-r9-large-memory-x64`**, its step 23 min 47 s.

The red job's log needs a login, which this host has not (`gh`'s token is
invalid), so the first failure was read from the timing as the load
stage's 900 s limit, and `7017245` raised it.  On `7017245` (`xtask` run
46314684307: 10 of 10; `gates` run 46314684298) the same job failed again,
its step 30 min 04 s — nowhere near either limit.  That reading was wrong.

What is known: the leg's boot stages take about a second; the 1 GiB awk
load is the one stage that is work, and it touches about 3.7 GiB of the
guest's memory; the gate backed every size's guest with a sparse file, so
the load also wrote as much to the host's disk; and the leg passes here
pinned to two efficiency cores (274 s), so CPU is not the issue.  Which of
a runner's limits failed the leg is unread.  The owner's question named
the defect: a runner's memory and disk are not known, so the job's outcome
there was decided by the host, not the kernel.

So the gate reads its host (`307f63e`): memory when the available memory
holds the whole guest, a sparse file when it holds only what the leg
touches, and a refusal before any boot, by name, otherwise.  And CI runs
the 8G **boot leg** only (`R9_LARGEMEM_LOAD=0`: the machine managed and
mapped, the heap's cursor taken) — a leg any runner can back; the 1 GiB
load is the KVM host's four-size series.  The job prints the runner's
CPUs, memory and disk first, for the record.

**CI on `307f63e`: green — `xtask` run 46319851344, 10 of 10; `gates` run
46319851451, 19 of 19**, the large-memory job's step 10 min 01 s, the build
and the boot leg.  `main` is green on CI end to end for the first time
since the closure was pushed.  (The runner's limits the job now prints are
in its log, which a login can read from here on.)

Before all of them, `8dc32e9` was green at 13 of 13.

One thing CI does that this host cannot: the `test-aarch64-host` job on the
arm runner compiles the aarch64 crate's host tests.  They were run here under
qemu (74 and 90, both legs green).

## 5. What the owner does at this stop

1. **Review** the cumulative `port/src` diff (section 1).
2. **The aarch64 HVF runs** on the Mac (section 3).
3. **Approve Phase 5 complete**, or name what it lacks.

The push is made (2026-11-29, the owner's word) and CI on the pushed tip has
been read: section 4.

## 6. Decisions the records hold for the owner (none taken here)

1. **The IOMMU.** The kernel has no IOMMU driver; it now detects and reports
   one and proves its physical DMA works through an untranslated unit.  What
   it should do on a machine whose firmware left translation on — program
   identity contexts, or switch translation off — is undecided
   (`.planning/SCALE-AUDIT.md` section 10).
2. **The UEFI gate's loader is a GRUB built with one patch**
   (`nix/grub2-efi-leave-module-pages-alone.patch`): GRUB 2.14's own text
   protection faults on its relocator under OVMF 202608.  BIOS boots never
   run it.  Keep it until GRUB or OVMF fixes the interaction upstream, or
   drop the EFI leg — the owner's call.
3. **aarch64's heap** stays its first extent (no supplier published); the
   kernel-side work is the supplier function (x86_64's is twelve lines).
   When aarch64's storage or network work needs it is the owner's to time.
4. **The frame allocator's hand-out order** (the owner's open question of
   2026-11-28): still lowest-first; the interleaving note in STATE.md gains
   one constraint — the heap's extents must stay contiguous in physical
   memory.
5. **`faulttrace` as the first word of a boot line panics the boot** (the
   pairs parser treats a bare word as a continuation).  It is on no gate's
   command line; it could become `faulttrace=1`.

## 7. What is ready for Phase 6

Phase 6 (Guide Phase 4 — Distributed 9P Extensions and Service Discovery)
depended on Phase 5 alone when its preparation was written the same day:
`.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-RESEARCH.md`
(five read-only research passes, with `file:line` anchors) and
`06-CONTEXT.md` beside it.  **The owner answered its fifteen questions on
2026-11-29** (`06-CONTEXT.md`, D-01 to D-15): three waves with a stop
after each, the network leg first; and one decision reaches beyond the
phase — the Rust std for r9 (Phase 9) is built before Phase 6, with
factotum pulled forward from Phase 12 as its first consumer (D-03).  The
requirements and the roadmap carry the amendments.  No plan is written.

What the owner should know before choosing to run it:

- **The wire is done; the semantics are nothing.**  All ten new opcodes
  are encoded, decoded and pinned since Phase 4; no server handles one.
- **There is no 9P server in a default boot** — the one in the kernel is
  boot-gated, synchronous and single-client — and the kernel's mount client
  cannot receive a message the server initiates (a lease revocation has no
  receiver today).
- **Fourteen things the requirements assume are absent**, among them a fid
  lookup by number, an epoch in `Rversion`, a kernel 9P listener, a
  TCP-capable mount client, multicast receive, UDP over IPv6, a wall clock
  on x86_64, and `segattach` (a syscall, against the locked IG-D03).
- **No venue exists for a two-node test**; CI's slirp carries one guest and
  no multicast.
- **Three premises contradict locked decisions**: the volatility classes are
  not Qid bits (D-27); `NOFID_CURRENT` is also the re-key exchange's
  reserved afid; every TLV bit is allocated.
- **The design text is in `.planning/intel/constraints.md` and the
  superseded documents it points at, not in `docs/`** — and the beacon's
  stated size (192) does not match its fields (202): W7, still open.

The research recommended three waves with the kernel-side semantics first
(proved in the loopback and the host harness, in CI), then the network
leg, discovery last.  The owner chose the waves with **the network leg
first**, then the semantics, then discovery (D-01), and decided four other
questions against the research's recommendation: factotum is pulled
forward and the std is built first (D-03), the re-key afid is renumbered
(D-06), the ring is built in this phase (D-12), and the geometric chunk
spine is taken now (D-14).

**Found by that research and fixed the same day** (`fix(x86_64): the
network stack's clock ran ten times slow`): x86_64 fed the 100 Hz tick
counter to a clock the stack reads as milliseconds.

## Cleared (2026-12-01)

The owner: "clear phase 5's stop 4 because the aarch64 HVF series passed."

Phase 5 is complete by the owner's word: the cumulative `port/src` diff
(section 1) is approved with it, and the aarch64 HVF series of section 3
ran on the owner's Mac and passed.  `main` had moved on when the word
came — `ebcbaf8`: Phase 9's plans 09-01 to 09-06 and Phase 17's records
after the closure — and the series is recorded as the owner's word, on
whatever kernel the Mac held.

Two things the clearance does not do:

- The requirement rows of Phase 5 in `.planning/REQUIREMENTS.md` are not
  ticked by it.  25 of the 28 are open there though all 27 plans are
  executed (CORR-03, CORR-05 and DEBT-04 are the three ticked); each row
  is to be read against its plan's summary and the tree before it is
  ticked — a records task of its own, not closed by the owner's word
  alone (`DEBT-05`'s threat-model row among them: `docs/threat-model.md`
  still names the retired items four times).
- Phase 8's SMP-05 (the full arm64 HVF series on the kernel of that
  phase) stays open: the series here is this closure's.
