# H23 — growable fd table (proposal)

Status: APPROVED by the owner on 2026-12-16, with the decisions below. The
diff is updated for decision 1. It is still a `port/src` change kept out of
the commits, applied from the diff file.

## Owner decisions (2026-12-16)

1. **dup follows Harvey.** `install_at` refuses a target at or past
   `capacity + DELTAFD` (Harvey growfd `if(fd >= f->nfd+DELTAFD) return -1`).
   A dup therefore grows the table by one chunk at most. A refused dup
   leaves the table unchanged and the chan with the caller, and sys_dup
   closes that chan. The error string on both arches is now Harvey's Ebadfd,
   `fd out of range or not open`, for every bad newfd (sysdup's
   `fd<0 || growfd(f, fd)<0` arm). It was `dup: bad new fd`. The two
   existing negative-newfd tests now expect the new string.
2. **FD_LIMIT stays 4096 = MAX_SNAP_FDS.**
3. **No boxed chans.** Slots stay `Option<Chan>`.
4. **No "exceeds N fds" warning.**

New tests for decision 1:
- port `dup_grows_one_step_at_most_as_harvey_growfd`: a dup to
  capacity+DELTAFD-1 grows exactly one chunk. Dups to 3*DELTAFD, 250 and
  4095 are refused with the table unchanged and the chan returned. An
  in-range occupied target evicts.
- arch `a_dup_past_one_step_is_refused_closing_the_chan`, both arches.
- The limit and copy tests now climb one step per dup.

Re-verified with the updated diff applied (12 files, +794/−218):
- `cargo xtask test`: 166 suites, 3317 tests, 0 failed.
- All three clippy legs exit 0, with no new warnings.
- `cargo xtask std --program srvtest` builds on aarch64 and x86-64.

Risk 1 below is resolved by decision 1. Open questions 1–4 are answered
above.

Original proposal follows.

Status at proposal time: PROPOSED. `port/src` change, so it is not committed. It ships as
`H23-kernel.diff` (apply with `git apply` on top of the ds commit
`feat(ds): roaring first/next_absent and chunked slab for growable tables (H23)`).
The diff also carries the aarch64, x86_64, std-overlay, port/tests and xtask
edits that depend on it, so one apply gives a tree that builds.

## What changes

`FdGroup<const N>` used to be a `Vec<Option<Chan>>` filled to N = MAX_FDS =
100 slots for every process. H23 replaces it with a table shaped like
Harvey's Fgrp, built on `ds/`:

| Harvey (sys/src/9/port) | r9 after H23 |
|---|---|
| `Fgrp { Chan **fd; nfd; maxfd; }` (portdat.h) | `FdGroup<LIMIT = FD_LIMIT> { slots: ds::slab::chunked::ChunkedSlab<Chan, DELTAFD> }`. `capacity()` is nfd and `maxfd()` is maxfd, which is Roaring `last()` and stays exact after closes (Harvey's fdclose walks maxfd down by hand). |
| `DELTAFD = 20` | `port::fdgrp::DELTAFD = 20`. A fresh table is one 20-slot chunk and grows one chunk at a time. |
| `dupfgrp(nil)`: nfd = DELTAFD | `FdGroup::new()` (RFCFDG, Proc construction, the exit-husk singleton) |
| growfd: `nfd >= 5000` refuses | `FD_LIMIT = MAX_SNAP_FDS = 4096`, so fds run 0..4095 (see "Hard limit") |
| findfreefd / newfd: lowest free | Roaring `next_absent(0)` on the occupied set (`lowest_free`) |
| newfd2: two lowest, one lock | `free_pair` plus `fdgrp::install_pair`. Both fds are found and filled in one lock hold, or neither is. |
| sysdup with growfd | `fdgrp::install_at`. It grows by one chunk at most and refuses a target at or past capacity+DELTAFD with Ebadfd (owner decision 1). |
| dupfgrp(f): nfd = maxfd+1 rounded up to DELTAFD, copies 0..=maxfd | `fdgrp::copy_of` / `deep_copy`: the copy gets `copy_capacity()` chunks (the ones through maxfd, at least one) and dups only the occupied slots |
| closefgrp: 0..=maxfd | `drain_all` = `take_all`, which walks up to the highest occupied index |

Unchanged: `op_ref`/`op_done` and the K4 shared-offset cell (`Chan::shared_off`
is untouched, and `op_done` mirrors it into the slot as before), `take`/`store`
(fversion/mount check-out and write-back), `take_cexec`, `ref_clone`,
`list_open` (devdup and the migration capture), `any_untrusted`, and the
rfork share/copy/empty arms. MAX_SNAP_FDS stays 4096. The capture still
walks `list_open` and `get`.

Arch: `MAX_FDS` becomes `port::fdgrp::FD_LIMIT`, so every `FdGroup<MAX_FDS>`
type is the default `FdGroup`. These callers now go through the locked
helpers:
- `fd_install_lowest` → `install_lowest`
- `fd_install_pair` → `install_pair`
- `install_fd_at` → `install_at`
- rfork RFFDG and `split_fd_group_in_place` → `copy_of`
- preopen → `store`
- x64 tests → `get`

Std overlay (H18's ae6bfc40 assumed a fixed table of 100):
- New `os::fd_end()` returns one past the highest open fd. It reads the
  `#d` listing (devdup qid path `2*fd+1` / `2*fd+2`), reassembles records
  across reads, uses only the stack and floor syscalls, and is safe between
  fork and exec.
- The exit sweep closes `0..fd_end()`.
- The child's pre-exec sweep closes `3..fd_end()`.
- If `#d` cannot be read, it falls back to the limit, 4096, which is slow
  but leaks nothing.
- Without this, a sweep to the limit would cost 4096 close syscalls on
  every spawn and every exit.
- `xtask/tests/fd_table.rs` pins the chain: kernel `MAX_FDS = FD_LIMIT =
  MAX_SNAP_FDS`, std fallback 4096, and both loops use `fd_end()`.

## ds extension (committed separately, general purpose)

- `RoaringBitmap::first()` returns the minimum value (a lookup, mirroring
  `last`).
- `RoaringBitmap::next_absent(from)` returns the lowest value ≥ from that is
  not in the set. Each container form is handled: array walks the run of
  consecutive values, bitmap uses an inverted-word `trailing_zeros`, run
  skips past the run. It carries across chunk keys. Differential tests run
  against the BTreeSet model across all five value distributions with
  `run_optimize`, plus per-form edge tests (whole-chunk runs, holes in a
  bitmap, the top of the u32 range).
- `ds::slab::chunked::{ChunkedSlab<T, CHUNK>, ChunkReserve, GrowPlan}` is a
  growable slab of owned values:
  - Storage is `CHUNK`-slot heap chunks, each built in place with no stack
    temporary, plus a Roaring occupied set.
  - API: `replace`, `take`, `get`, `get_mut`, `lowest_free(_from)`,
    `max_index`, `iter`, `take_where`, `take_all`, `copy_capacity`,
    `copy_into`.
  - Growth: `plan_to_cover` (under the lock) → `ChunkReserve::for_plan`
    (outside it) → `grow_from` (under it, moving only boxes, and false if the
    reserve no longer covers the current plan). The retired directory and
    unused chunks stay in the reserve and are freed after the lock.
  - 12 tests, among them pointer stability across growth, stale-plan
    refusal, the directory swap, drop counting, and a random-edit test
    against a BTreeMap model.
  - It lives under `slab/` so the existing `cargo xtask miri` filter `slab`
    covers it. Run under Miri with 4 seeds, all 12 pass and Miri reports
    nothing.

## Memory per process

Measured: `size_of::<Option<Chan>>() = 240 B` (test
`a_fresh_table_costs_one_chunk_of_slots`). Directory entries are 16 B each.
Roaring adds about 0.2 KiB at small fd counts and 2 B per open fd.

| case | H18 (fixed 100) | H23 |
|---|---|---|
| fresh / typical process (maxfd < 20) | 24,000 B = 23.4 KiB | 4,800 B slots + ~0.3 KiB ≈ **5.0 KiB** (4.7x less) |
| RFFDG child of a typical process | 23.4 KiB | ≈ 5.0 KiB (sized to maxfd) |
| exit-husk singleton | 23.4 KiB | ≈ 5.0 KiB |
| 100 open fds | 23.4 KiB (full) | 5 chunks = 23.4 KiB + ~0.5 KiB |
| rio with many windows (e.g. 150 fds) | impossible (limit 100) | 8 chunks ≈ 37.6 KiB |
| full table (4096 fds) | impossible | 205 chunks ≈ 961 KiB + 4 KiB dir + 8 KiB set ≈ 0.95 MiB |

A live table never shrinks, which matches Harvey. A process that once held
many fds keeps its chunks until exit. Its RFFDG children are sized to its
current maxfd.

## Lock / SMP story

- The fd-group lock is an MCS spin lock that a family's threads share.
- **Growth never moves a live chan.** Each chunk is its own `Box<[Option<Chan>]>`.
  A growth pushes chunk boxes and, at most, swaps the directory of chunk
  pointers. References and op-refs are clones taken under the lock, never
  pointers into the table, so moving them would have been memory-safe
  anyway. This is about cost and latency under a spin lock.
- **Chunk allocation happens outside the lock.**
  - `fdgrp::with_room` does the following:
    1. Locks and computes the target fd. It is None when the op is refused.
    2. Calls `grow_from(reserve)`.
    3. If the reserve falls short, takes the `GrowPlan`, drops the lock,
       builds the reserve, and loops.
    4. Once the room is there, runs the install in the same critical
       section, so no sibling can take the slot between the check and the
       fill.
    5. Frees the reserve's leftovers after the lock.
  - A sibling that grows or fills the table in between only changes the
    plan on the retry.
  - The retry is bounded by FD_LIMIT. Each extra round needs a sibling that
    keeps filling the table faster than this thread can allocate.
  - `copy_of` (RFFDG) works the same way: it sizes under the lock, allocates
    outside, fills under the lock, and re-sizes if the source grew.
- **What is still allocated under the lock** (small and bounded):
  - Pre-existing: `Chan::dup` / `op_clone` clone the chan's path `Vec` in
    `op_ref`, `ref_clone` and the copy.
  - Pre-existing: `take_cexec`, `list_open` and `drain_all` build their
    output `Vec`s.
  - New: the Roaring occupied set's array-container edits. These are 2 B
    per fd, amortised doubling, at most 8 KiB at 4096 fds, and there is one
    container below 65,536 values.
  - The direct `FdGroup` methods (`store` / `alloc_lowest` / `install_pair` /
    `deep_copy`) grow by allocating if asked past their capacity. They
    remain for host tests and in-place construction. The one kernel use
    under a shared lock, the fversion/mount write-back `store`, only targets
    a slot that already exists, so it never grows.
- The fdgrp leaf-lock rule is unchanged: every close-dispatch still happens
  after the lock drops.

## Hard limit: 4096, not Harvey's 5000

Harvey's 5000 is an arbitrary "unbounded allocation is unwise" cap.
r9's `/proc/n/snap` encoder refuses more than `MAX_SNAP_FDS = 4096` fd
records (`proc_mig.rs:463`, wire field `u16`). Setting the table limit to
the snapshot cap means every live table stays migratable. The test
`a_grown_table_round_trips_through_the_snapshot` encodes a full 4096-fd
table. The limit also keeps the occupied set within one Roaring array
container. 4096 is about 41x H18's 100. If the owner prefers 5000, change
`FD_LIMIT` and raise `MAX_SNAP_FDS` to at least 5000 together (the field is
u16, so the wire format allows it), and update the std fallback.

## Risks

1. **dup onto a high fd.** Harvey refuses `dup(x, n)` for n ≥ nfd+DELTAFD:
   growfd grows only one step. H23 grows to any n < 4096, as H18 accepted
   any n < 100. A single `dup(0, 4095)` therefore allocates about 0.95 MiB
   for that process. That is bounded by the limit and outside the lock, but
   it can be done in one call. See open question 1.
2. **Std `fd_end` depends on `#d`.** It relies on devdup's qid scheme
   (`2*fd+1`/`2*fd+2`) and on `#d` being reachable. Where `#d` is not
   reachable it falls back to a 4096-close sweep, which is correct but slow.
   A future `RFNODEVS`-style restriction would hit that path.
3. **A live table never shrinks.** This matches Harvey.
4. **Harvey's "process exceeds N file descriptors" warning** (unlockfgrp
   `exceed`) is not ported.
5. **This is an x86_64 kernel byte change.** CI is the check (CORR-02 has
   landed).
6. **No boot gate has run.** The QEMU slot was owned elsewhere. Everything
   below was host-run only.

## Tests

Host, with the diff applied, on HEAD plus the ds commit:
- `cargo xtask test`: all passed (166 suites, 3315 tests, 0 failed).
- New `port/tests/fdgrp_growth_test.rs` (13 tests):
  - the limit is the snapshot cap
  - fresh-table memory is 1/5 of H18's
  - growth across the 20/40/60 step boundaries
  - lowest-free reuse and maxfd following closes
  - a pair straddling a boundary
  - the hard limit with chans handed back, and a refused pair consuming
    nothing
  - a small-limit table
  - dup growing one step at most, as Harvey's growfd (refusals leave the
    table unchanged), and evicting an occupant
  - RFFDG copy sized to maxfd, shrinking after the high fd closes
  - K4 offset shared on a copied high fd
  - 60 pipes = 120 fds, each carrying its own text
  - 4 threads × 150 installs/pairs across growth: distinct, dense, exact
    capacity
  - a sparse grown table (fd 999, fd 4095) round-tripping through the
    snapshot encoder, and a full 4096-fd table encoding
- Arch host tests (both arches): the last fd installs and the limit is
  refused with the chan closed; an RFFDG copy keeps fd 99 and is 100 slots.
  The existing release/split/sharer tests also pass.
- Existing `fdgroup_test` (K4 offset, slot mechanics at `FdGroup<32>`),
  devdup/devsrv/kdev_parity tests, and the updated `xtask/tests/fd_table.rs`.
- `cargo xtask clippy` (default, `--arch aarch64 --config virtshell`,
  `--arch x86-64 --config q35cpu`): exit 0. No new warnings. The only
  warnings in touched files are pre-existing lints on unchanged lines of
  aarch64/src/proc.rs.
- `cargo xtask std --program srvtest` for aarch64 and x86-64: builds the
  overlay with the new `fd_end`.

Boot gates the owner must run before merge (not run here):
1. arm64 quick pass: `nix run .#boot-r9-smoke`, `boot-r9-tier1` with
   R9_ACCEL=hvf and tcg, `boot-r9-net-smoke` (known H13 meshscale timeout),
   `boot-r9-cpu`.
2. std-r9 gates, all 29 srvtest checks. The ones that matter most:
   - `fd-many-pipes` (80 fds, crossing 4 growth steps)
   - `ns-rfork-fdg` (a copied table growing past 20)
   - the spawn/exec and exit paths, which now read `#d`
3. x64 CI (xtask.yml, including boot-test-x86-64).
4. Desktop evidence: rio with more than 8 windows (the H18 trigger), and
   acme.

## Open questions for the owner

1. Should `dup(old, new)` follow Harvey and refuse new ≥ nfd+DELTAFD (it
   bounds growth per call to one chunk), or keep H18's "any fd below the
   limit" as proposed?
2. Hard limit: 4096 (equal to MAX_SNAP_FDS, as proposed), or Harvey's 5000
   with MAX_SNAP_FDS raised?
3. Box the slots? `Option<Box<Chan>>` would cut a fresh table from 4.8 KiB
   to 160 B, Harvey's `Chan*` shape. The cost is one small allocation per
   open, and the API would need a pre-boxed chan to keep that allocation
   outside the lock.
4. Should Harvey's exceed-every-100 warning be ported?
