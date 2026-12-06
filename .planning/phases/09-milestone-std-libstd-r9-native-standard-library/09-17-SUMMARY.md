# Plan 09-17 — `std::alloc`'s large buffers in one shared segment: summary

**Status (2026-12-06).**  STD-06's allocator half — "large buffers via
`segattach(2)`", the one open item plan 09-10's records left — is built and
on `main`: `fa0d0d0` the floor and the leg, `c49fa64` the documents (the tree
verified as `fab2d5a`/`320a836` before it was carried over `main`; the same
code, byte for byte, outside `.planning`).  STD-06 is ticked.  Not pushed.
The owner's word that asked for it (2026-12-05): "Build the STD-06 allocator
half."  No kernel byte changed.

## What was built

- **The floor (`sys/src/libstd_r9/overlay/files/std/src/sys/alloc/r9.rs`).**
  A layout of two mebibytes or more is whole pages of one segment of the
  `shared` class, `segattach(2)`'d once with `SG_CEXEC` at a process's first
  allocation — `init_arena`, under the allocator's lock, from `lock()`, so
  before the process has a thread.  The segment is `0xffff_f000` bytes (a
  `ulong`'s worth less a page: the kernel takes the length's low 32 bits and
  rounds it to a page) and the kernel places it under USTOP, at
  `0x7fef_f000_0000`; a thread's stack is attached below it.  A table of
  1,024 spans cuts it: a buffer is taken at the tail or at the first free
  span that holds the size (split when the table has room), grown in place
  over the free span after it or the tail, cut in place with the pages cut off
  given back, and a free joins its neighbours and — at the end — the tail.
  A span's pages go back to the kernel by `segfree(2)` outside the lock, the
  span marked `Freeing` so nothing takes it meanwhile; a `zero` flag says
  whether its pages read as zeros, so `alloc_zeroed` writes nothing unless the
  kernel would not take a span.  `in_arena` is one lock-free read of two
  addresses that are published once.  dlmalloc over the break stays for
  everything else and serves what the segment cannot: a small layout, one
  aligned above the page, the buffer past the table, a process whose attach
  failed.
- **The leg (`sys/src/libstd_r9/examples/alloctest`).**  The chain image's
  tenth r9-built member, twelve checks in one sequence, each naming itself
  (`alloctest: ok <name>`), fork-cost first:
  fork-cost, realloc-grow, realloc-neighbour, realloc-shrink, zero-fresh,
  released, zero-again, above-stacks, threads, realloc-cross, align-fallback,
  table-full.  `/bin/alloctest <name>` runs one check alone.  Its oracle for
  the kernel's frames is `#c/swap`'s `<used>/<total> user` line.
- **The gate.**  The allocator leg is the std gate's last: twenty-five
  stages — the banner, each `ok` line, the measured lines by shape (the
  fork's ratio, the pages given back, the frames a byte a buffer took are read
  by `stage_take` and printed with the pass) — the pass line, the prompt, a
  whole-capture count of twelve `ok` lines and no `FAIL`.  The gate is 199
  stages.
- **The documents.**  UNSAFE-AUDIT's row and its allocator delta, HowItWorks's
  clause and bullet, the overlay's README.

### What the leg measured (the clean tree, under KVM and TCG)

| Reading | `main` before (dlmalloc over the break) | Now |
|---|---|---|
| A spawn's median with 64 MiB of large buffers alive, against without | 15.6–16.0 times (KVM: 102–104 ms against 6.5 ms); 12.4 (TCG: 1.26 s against 101 ms) | **1.0 times** (7.3 ms against 7.0 ms) |
| The frames a 32 MiB buffer written through took, and gave back at its free | 8,330 taken, **0 given back** | 8,192 taken, **8,192 given back** |
| A 4 MiB buffer grown to 8 MiB | moved (the heap's copy) | in place |
| A 4 MiB buffer cut to 3 MiB | 0 frames back | 239–244 frames back |
| 1,025 buffers of 2 MiB reserved, untouched | 207,895–208,324 frames (the guest's last free one) | 0 frames; the last is the heap's |
| A byte written into each of 1,025 buffers | — | 1,936–2,064 frames; 1,408 of them back at the free |
| A large buffer's address | `0x402a20`, the heap, under a thread's stack | `0x7fef_f000_0000`, above every thread's stack |

### The plan's must-haves, each to where it stands

- *Large buffers in one shared segment, grown and cut in place, pages back at
  the free, zeros fresh and after a free* — `realloc-grow`, `-neighbour`,
  `-shrink`, `released`, `zero-fresh`, `zero-again` pass.
- *Every thread has it; a fork to exec copies none* — `above-stacks`,
  `threads`, `fork-cost` pass; the kernel's own line at each exec says
  `releasing 3 attached segment(s)` with the arena and 2 without.
- *The heap serves what the segment cannot* — `realloc-cross`,
  `align-fallback`, `table-full` pass.
- *The leg* — twelve `ok` lines in the gate's capture, under KVM (twice) and
  TCG (once) from the clean tree, and once more each before the commit.
- *No kernel byte; no new floor* — the commits touch no path of `x86_64/`,
  `aarch64/` or `port/`; the floors are the five they were.

## The RED, kept

`09-17-RED.log`: `main` at `b327747` with the leg program (the committed one,
byte for byte) and its manifest member alone; the overlay is `main`'s.  Each
check alone, under KVM and under TCG:

- **fork-cost** — 15.6 times under KVM (102.3 ms with the buffers alive, 6.6
  without), 12.4 under TCG: FAIL.
- **released** — 0 of the 8,330 frames given back: FAIL.
- **above-stacks** — the buffer at `0x402a20`, the thread's stack at
  `0x7fff_feff_ef3f`: FAIL.
- **realloc-grow** — the buffer moved from `0x401d00` to `0x801d10`: FAIL.
- **realloc-shrink** — 0 frames back (1,891 then 1,892): FAIL.
- **table-full** — reserving the buffers untouched cost the kernel 207,895
  frames: FAIL.
- **threads** passes there, as it should: it is a property of the new
  allocator's segment, not a defect of the old.
- Every check in order ends at the first, fork-cost.

The same series an hour before, with the program as it was before rustfmt
laid it out, read the same (16.0 and 15.7 under KVM, 12.4 and 12.3 under TCG;
207,907 and 208,297 frames): its lines are the log's last section.  The
first form of fork-cost — run last, measuring "without" after the drop —
passed on `main` at 1.0: the break keeps the 64 MiB resident, so both medians
held the copy.  It runs first now.

## Findings for the kernel (observed; none fixed — no kernel byte changed)

- **The fork's copy is the break's pages.**  With 64 MiB of large buffers
  resident, a spawn cost 15.6 times one without (KVM: 97.7 ms more for
  64 MiB, 1.5 ms a mebibyte; TCG: 1.16 s more, 18 ms a mebibyte); with the
  buffers in a shared segment it costs the same as without.  Plan 09-11
  measured the 0.98 ms a mebibyte; this is what it means at 64 MiB.
- **The break maps a growth eagerly, and under memory pressure that drives
  the pager.**  On `main`, 1,025 reserves of 2 MiB that nobody wrote took
  207,895 frames — every free frame of a 1 GiB guest — and the kernel's pager
  made room for pages no process had touched (one capture: 151 passes,
  325,135 pages out).  The program survived; it is work for nothing.
- **`#c/swap`'s `user` line counts every frame that is not free**, a
  page-table page with its page: a byte written into a buffer of its own
  2 MiB window cost two frames, for most of the 1,025 (1,936–2,064); at the
  free the buffers' pages went back (1,408 frames) and the page tables the
  kernel built for them stayed until the process exited, when the count was
  what it had been.  The mechanism — page-table pages — is my reading of the
  numbers, not a thing I followed in the kernel's code.
- **The kernel places an attached segment under USTOP** and the next segment
  below it: the arena's first byte is USTOP less its length, and a thread's
  stack came directly under the arena (193 bytes below its first buffer).

## Verification

From one clean worktree at `fab2d5a` (`p9-17/verify.sh`; the code `main` has
as `fa0d0d0` and `c49fa64`):

| Step | Result |
|---|---|
| `cargo xtask check`, `clippy` ×3 (x86_64, aarch64 virtshell, q35cpu), `build` aarch64 | rc 0 each |
| `cargo xtask test` | 1,598 passed, 0 failed, 4 ignored; the overlay lints' findings empty |
| The std gate, KVM ×2 and TCG ×1 | 199 stages each, `ALL STAGES PASS`, twelve `ok` lines; the fork's ratio 1.0 in all three |
| The 18 gates | rc 0 each — but one: `boot-r9-net-smoke-x64` died at `banner` in the batch because a quick gate of mine held the forwarded port 5670 on the host; PASS alone after the batch (9 s) |
| The swap gates, whose programs are std-built | `boot-r9-swap-x64` rc 0 (66 s); `boot-r9-swap` (aarch64) rc 0 (49 s) — the aarch64 std build compiles the floor |

Before the commit, on the tree as it stood: the host suite (the warning sets
identical to the RFSTACK tip's), the std gate under KVM (168 s) and TCG
(254 s), both swap gates.  rustfmt, measured on copies beside the repo's
`rustfmt.toml` (the base file 0 hunks, so the tool had run): `alloc/r9.rs`
2 hunks and the program 16, each laid out by the tool's output, 0 after.  The
audit, measured by the overlay lints' own scanner: `alloc/r9.rs` 12 unsafe
blocks, 4 unsafe fns, 3 unsafe impls, 1 extern block (5, 4, 2, 1 before); the
overlay's totals 73 blocks, 28 fns, 6 impls, 1 extern block, 1 `global_asm!`.

## Decisions taken (each reversible)

- **Two mebibytes is a large buffer**: the kernel's own window (Phase 17's
  D-14 promotes a dense 2 MiB window of a shared segment); a buffer from
  there up fills whole windows where it is written through.
- **The unit is the page**, and a buffer is rounded up to one.
- **One segment of the `shared` class with `SG_CEXEC`**, not a segment a
  buffer: the class is one page map for every holder, so a thread shares the
  buffers as it shares the heap and a fork copies none of them; the flag
  releases it in a child at its exec.  A private segment would be copied page
  for page at every fork; a segment one thread attaches is in no sibling's
  page tables (a member's attach is a "join").
- **Attached at the first allocation, in `lock()`**, once: whichever
  allocation comes first in a process, the arena exists before any thread.
- **1,024 spans, first fit**, and the heap past them: the table is 24 KiB of
  static data and a scan of it is a microsecond.
- **`segfree` outside the lock** through a span marked `Freeing`: a syscall
  that frees a thousand pages must not hold every other thread's allocator.
- **The zero flag**: the kernel hands pages back zeroed, so `alloc_zeroed` has
  nothing to write; it writes only when the kernel would not take a span.
- **dlmalloc is unchanged** and remains the fallback; its callbacks still
  refuse to give the break's pages back.
- **fork-cost's bound is 4.0 and it runs first**: the reading on the new
  allocator is 1.0–1.1 and on the old 12–16.
- **`table-full` asks the buffers' pages back, not the count's return**: a
  page-table page is the kernel's until the segment goes.
- **The leg runs after the network leg**, on the same boot: the family and
  the heap it leaves are what the arena is born into.

## Limits, recorded

- 1,024 large buffers alive at once; the rest are the heap's (and the break
  maps each eagerly).
- A layout aligned above the page is the heap's.
- A large buffer shrunk to a small size keeps its last page in the arena
  until it is freed.
- A child forked to exec allocates nothing between its fork and its exec —
  the discipline of plan 09-11, unchanged; the arena makes it no looser and
  no tighter.
- aarch64: the floor is shared and compiles there (the aarch64 swap image
  builds it); no aarch64 program allocates a large buffer in any gate until
  plan 09-14.
- The arena's address range is 4 GiB − a page of a process's 128 TiB: one
  page-table entry's worth at the top, and nothing is mapped in it until a
  page is touched.

## What differs from the plan

The plan was written with the work: its tasks and risks are what was done.
One thing changed under it — `table-full`'s assertions.  The first form asked
the kernel's frame count to come back to where it began after the frees, and
it failed on the new allocator by 784 frames: the page tables of 1,025
windows.  The check now asks what is the allocator's — the buffers' pages go
back — and prints the rest.

## Found beside the plan

- **A probe of mine was a `Vec<i32>`.**  Hunting that 784, I wrote probes
  that reserved `Vec::new()` and pushed `1`: a `Vec<i32>` reserves in
  elements, so each asked for 8 MiB, the arena (4 GiB less a page) was full
  at the 512th, and the rest went to the break.  I read that for an hour as a
  fault of the allocator or the kernel; an instrumented floor and a typed
  probe showed the table filling exactly at the 1,025th buffer, as designed.
- **A failed image build leaves the old image in place**, and I booted it
  once as if it were the new one: a build's rc is read before anything runs.
- **"Without" is not without on an allocator that never gives a page back**:
  fork-cost's first form passed on `main` at a ratio of 1.0.
- **A Python heredoc lost a level of backslashes** and wrote the driver's
  `\r` as a carriage return: the driver is generated from raw strings now,
  and the generator refuses to write a carriage return.
- **A probe with no verdict line costs a scratch driver its whole timeout**
  (300 s a boot): the driver's own pitfall, met again.
- **The quick gate forwards drawterm's port on the host, and so does the
  net-smoke gate**: a quick gate of mine (the CI flake's hunt, plan 09-12's
  open item) ran beside the verification batch and killed one of its gates at
  `banner`.  One gate that forwards the port at a time, across worktrees; the
  hunt's runs go through a private network namespace now.

## Open

- The page tables a freed sparse segment leaves behind (the third finding):
  the owner's to weigh or to leave.
- aarch64's std gate (plan 09-14) carries the floor's first run there.
- Nothing is pushed.
