---
phase: 09-milestone-std-libstd-r9-native-standard-library
plan: 05b
type: execute
wave: 2
depends_on:
  - "09-05"
files_modified:
  - ds/src/tpht/growing.rs (the steps and an insert through a shared reference; the diff shown first)
  - port/src/proclog.rs (insert-or-get; the diff shown first)
  - port/src/attach.rs (a segment's handle on AttachedSeg; the diff shown first)
  - x86_64/src/proc.rs, x86_64/src/fault.rs, x86_64/src/syscall.rs, x86_64/src/exec.rs
  - aarch64/src/proc.rs, aarch64/src/fault.rs, aarch64/src/syscall.rs, aarch64/src/exec.rs
  - sys/src/libstd_r9/examples/segshare/ (new, a raw program)
  - xtask/manifests/amd64/chain.toml
  - gates/x86_64/std-r9.expect, nix/gates/std-r9-x64.sh
  - UNSAFE-AUDIT.md, HowItWorks.md
autonomous: true
requirements:
  - STD-K03
  - STD-04
must_haves:
  truths:
    - "A shared-class segment is one segment object with one page map: whichever holder touches a page first, every holder finds that frame — on both architectures"
    - "A fork costs the pages resident in the parent, never the segment's size: a 2 GiB shared segment on the std gate's 1 GiB guest forks at once (today the fork materialises the whole segment and fails on the allocator)"
    - "A page's first appearance takes no lock beyond its home block's while the table has room; the table's own growth runs under the process table's lock, as the mapping log's does"
    - "segfree frees the span for every sharer: their leaves are cleared, their records dropped, one shootdown follows, and each sharer's next touch is a zero page"
    - "The segment's frames come back exactly once: the segment holds one reference and each mapping one (SHARED_PAGES); the last holder's release returns them and the table's"
    - "The shared reference count is an ordered map (D-17): a share and a release cost no scan, whatever the entry count"
  prohibitions:
    - statement: "No path walks a shared segment page by page — at a fork, a detach, an exec, an exit or a segfree; a walk visits the pages that exist"
      status: resolved
      verification: "the leg (the fork of a segment twice the guest's memory); grep for the sweep"
    - statement: "ds/src/tpht stays the one module in ds/ that holds unsafe, and no new module holds any"
      status: resolved
      verification: "cargo xtask lint's unsafe gate; the count before and after in UNSAFE-AUDIT.md"
    - statement: "Attached pages stay out of the page cache's reverse map; the evictor does not touch them"
      status: resolved
      verification: "unchanged: the reverse map's callers"
  artifacts:
    - path: "ds/src/tpht/growing.rs"
      provides: "an insert and the structural steps through a shared reference"
      contains: "pub fn insert_in_place"
    - path: "port/src/proclog.rs"
      provides: "insert-or-get on the frame-backed log"
      contains: "pub fn get_or_insert"
    - path: "sys/src/libstd_r9/examples/segshare/src/main.rs"
      provides: "the leg"
      contains: "segshare"
---

# Plan 09-05b — Lazily shared segments: one segment object and a page map

## Objective

A shared-class attached segment becomes what the donor's `Segment` is: one
object with one page map, so that a fork, a detach and an exec cost the
pages that exist, never the segment's size, and a page touched by any
holder is the page every holder sees (D-16; STD-K03, STD-04).  Plan 09-05
shares such a segment whole at the fork (`9c8411e`): `rfork` materialises
every page the parent lacks, one frame each — a segment larger than free
memory cannot be forked at all, and one that can be costs its whole size
in frames for a few touched pages.

## Decisions this plan rests on

D-16 (2026-11-30): the page map on the mapping log's kind of frame-backed
table; lock-free throughout — a page's first appearance takes no lock;
`segfree` frees for every sharer; the reference count in `SHARED_PAGES`
(the segment one reference, each mapping one); a re-check after the record
is published closes the race with `segfree`.  The two readings the plan
asked for were answered on 2026-12-01 (D-17, D-18 — at the end of this
plan).

What the code is today, checked 2026-12-01 at `ecf0af9`:

- `ds/src/tpht/growing.rs`: `lookup`, `remove` and `for_each` take `&self`
  under the structure's seqlock (`stable`, line 570: read the generation,
  run, start again if a step ran).  `insert`, `install_first`,
  `replace_with`, `move_to`, `step`, `finish` take `&mut self` — the
  consumer's serialised writers (line 40).  `insert` returns
  `Insert::Replace { block, in_new }` when the structure must change first
  and `Err(Exists)` when the key is there.  The shard's own `insert` takes
  `&self` and locks the home block (`flattened.rs:299`).
- `Slot::get`'s SAFETY comment (lines 235–239): the box is released only by
  `take`, "which a caller reaches through `&mut self` … and either excludes
  a live `&self` borrow of the slot".  Every mutation in the table is one
  atomic operation; the `&mut self` is there for the borrow checker, not
  for the hardware.
- `port/src/proclog.rs`: `insert(&mut self)` builds a table before the lock,
  installs under `L::held`, and steps under the lock with the walking flag
  and the handback after the reader tickets (lines 225–290).  Its header
  states the rule the change moves: "Inserts and every structural step run
  under the lock".  `Record` is two words, the key a page.
- `SHARED_PAGES` on both arches is `Vec<(u64, usize)>` with a linear scan
  under the `rfmem` spinlock (`x86_64/src/proc.rs:1089`); `share` inserts at
  2, `share_new(pa, count)` a page born shared, `release` true when the
  caller frees.
- The sweep to delete: `x86_64/src/proc.rs:4087-4112` and the same loop in
  `aarch64/src/proc.rs`'s `rfork`.  `alloc_phys_page` zeroes before it
  returns (`x86_64/src/proc.rs:580`), so a frame is zero before it is
  published.

## Tasks

1. **The table writes through a shared reference** (`ds/src/tpht/growing.rs`;
   the diff shown first).
   - `Slot::set` and `Slot::take` take `&self`: each is one atomic pointer
     operation already.  The guarantee the borrow checker gave — no `get`
     reference outlives a `take` — becomes a rule of the step code, written
     where the SAFETY comment says so now: a step holds no `get` reference
     across a `set` or a `take`.  Miri is its proof.
   - The steps take `&self`: `stepped`, `install_first`, `replace_with`,
     `move_to`, `step`, `finish`, `move_up_to`, `move_one`.  Exclusivity is
     the consumer's lock, as `proclog.rs` already assumes (`L::held`); the
     structure's generation, odd while a step runs, keeps a lock-free
     reader out of a half-changed structure, as it does for `lookup` and
     `remove` today.  `clear` and `Drop` are as they are.
   - `insert(&mut self)` keeps its signature and its answers for the mapping
     logs; its body is the shared-reference code.
   - `insert_in_place(&self, key, value) -> Result<Placed, TphtError>`:
     `stable` around what `insert` does once it has a table.  The key
     present → `There(value)`.  No table, a banked table at its grow
     percent, a home block holding two blocks' worth, the block or the banks
     full → `Full { block, in_new }`.  Else the home block's insert → `Now`.
     A step run under it restarts the closure, as it restarts a removal: an
     entry that moved with its block is found, one left in a block nobody
     reads is placed again, and `len` is put right.
   - Tests: the module's insert tests re-run through `insert_in_place` —
     `Now` where `insert` says `Done`, `Full` where it says `Replace`; two
     threads, disjoint keys, a table with room — every one placed and
     found; the same keys from two threads — one `Now` per key, the rest
     `There` with one value; a step run under a placement (the seam the
     module has for lookups) — the entry is found and `len` is exact.

2. **The log inserts through a shared reference** (`port/src/proclog.rs`;
   the diff shown first).  `get_or_insert(&self, record) -> Result<R, Full>`:
   a reader ticket around `insert_in_place`; `There(r)` answers `r`, `Now`
   the record; `Full` runs the structural protocol `insert` runs today,
   reached without `&mut self` — the table built before the lock, the
   walking flag, the handback after the tickets — and asks again.  The
   protocol is one function both inserts call.  The header's rule is
   rewritten: an insert that finds room takes no lock beyond its home
   block's; one that must change the structure runs under the lock.
   Tests beside the module's: two threads, one key, a frame each — one
   record in the log, the other frame back; the step under a placement.

3. **The count's home (D-17)** (both arches, `proc.rs`).  `SharedPages.map`
   becomes a `BTreeMap<u64, usize>`: `share` inserts at 2 or increments,
   `share_new` inserts a page born shared by `count`, `release` answers
   true at the last and drops its entry — the meanings and the lock
   (`rfmem`, VmShared) as today, the nodes from the heap as the `Vec`'s
   were, and no scan.  A test with a hundred thousand entries: shared
   twice, released once (false), released again (true, gone), the size
   exact after each; the RFMEM tests beside them unchanged.  Its own
   commit, before the segment object builds on it.
4. **The segment object** (both arches, `proc.rs` beside `SHARED_PAGES`).
   `SharedSegment { gen, pages: ProcLog<PageRecord, ArchFrames, Procs>,
   ronly }`, the record two words `{offset, frame}`, the key the page's
   offset in the segment, `Procs` the lock as for the mapping log.  The
   slots: `IrqSpinLock<Vec<Option<Box<SharedSegment>>>>` — the lock guards
   the list (attach, release, the scan), never a page; a fault takes the
   box's address under it and works through `&SharedSegment` after.
   `AttachedSeg` gains `segment: Option<SharedId>` (`port/src/attach.rs`;
   the diff shown first): `{ slot, gen }`, set by `segattach` for a shared
   class, `None` otherwise.  Slots are reused and generations never: a
   handle whose generation is not its slot's names a segment that is gone,
   and its first touch kills the process ("segment gone") rather than map
   a stranger's pages.  `segattach` takes no frame for the segment: the
   first page builds the first table (two frames).

5. **The first touch through the map** (`fault.rs`, both arches, the kind's
   leaf).  `pages.get(offset)`: a frame → map it, record it,
   `share_user_page`.  None → `alloc_phys_page`, then `get_or_insert`: ours
   → `share_new_user_page(pa, 2)` (the segment's reference and this
   mapping's), map, record; theirs → `free_phys_page` ours, map theirs,
   `share_user_page`, record.  Then D-16's re-check: the record published,
   the map still names the frame — else a `segfree` passed under this
   touch: unmap, drop the record, release, and take the fault again.

6. **`segfree` for every sharer; the release** (`syscall.rs`, `proc.rs`).
   `segfree(va, len)`: the map's records in the span — a walk, never the
   span's pages, so a terabyte freed with ten pages in it costs ten — each
   removed.  Under PROC_TABLE every process whose `attached` names the
   segment has its leaf cleared where its record names the frame, and the
   record dropped (`evict_user_frame`'s first phase,
   `x86_64/src/proc.rs:847`; aarch64's through `map_to`).  The lock let go;
   one `request_shootdown(None)`; then each mapping's reference released,
   then the segment's — `release_user_page` true frees.
   `segdetach`, exec's release and exit release their own mappings as they
   do today; the handle gone, a scan of the process table under
   PROC_TABLE for the id finds another holder or none: none, and the map's
   frames are released (a walk), the table's frames with the slot.  The
   last release prints the segment's accounting in the exit sweep's style
   (pages, frames back, the table's frames), and the gate requires it to
   balance.  The fork's sweep of the whole segment is deleted: the child's
   list carries the handle, and the log walk shares what is resident.

7. **The leg**: `segshare`, a raw program like `segtest` — a 2 GiB shared
   segment on the gate's 1 GiB guest.  The parent writes page 0 and the
   last page, forks; the child writes page 1 and reads both of the
   parent's; the parent reads the child's; the child writes page 700,
   which neither has touched, and the parent reads it; the child frees
   page 1 and both read 0; the parent detaches and the child's page 700
   still reads; the child detaches.  Stages in `gates/x86_64/std-r9.expect`
   in the `segtest-*` pattern; a third `rust` member in `chain.toml`.

8. Records: SUMMARY, ROADMAP, REQUIREMENTS (STD-K03), STATE, UNSAFE-AUDIT,
   HowItWorks, CONCERNS.

## Verification (IG-V01)

RED: on the kernel of `ecf0af9` the leg's fork materialises the segment
page by page until the allocator refuses — `rfork` answers with its error
— the log kept in the phase directory.
GREEN: twice under KVM and once under TCG; `cargo xtask test` (the table's
new tests, the log's, both arches' host tests — aarch64's through
`target/ap-debug/a64-host-tests.sh`); `cargo xtask miri` over the `tpht`
module with its seeds — the steps through a shared reference and the
placement under a step are Miri's to clear; `cargo xtask lint`'s unsafe
gate; the count of unsafe lines in `ds/src/tpht` before and after in
UNSAFE-AUDIT.md; every other x86_64 gate's stages unchanged; aarch64
smoke and net-smoke under TCG unchanged (D-13: no aarch64 leg before
09-14; its kernel side is proven by host tests and the gates).

## Risks and what to do about them

- **A `&self` take trades a borrow-checker guarantee for a rule.**  The
  rule is one discipline in one module and Miri's seeds are the proof.  If
  Miri or a test shows a reference held across a take, the steps stay
  `&mut self` and the segment's structure goes through a lock held only
  for the step — "lock-free throughout" keeps that one exception, and the
  owner is told before the change is made.
- **The re-check window.**  A first touch that meets a `segfree` on the
  same page publishes a record of a frame the free has dropped.  The
  re-check after publication catches it; the leg's `segfree` stage races
  nothing, so the proof is a host test with the test seam, not the gate.
- **`SHARED_PAGES` was a linear scan.**  One entry per touched page: n pages
  cost n²/2 comparisons — 2 GiB is 1.4 × 10¹¹, and an RFMEM fork of n
  shared pages pays it today.  D-17 makes the table an ordered map (task 3),
  so the segment's cost goes with the pages that exist, and the fork's
  goes with it.
- **The RED run exhausts the guest.**  The fork's unwind frees what it
  materialised and the evictor runs meanwhile; other processes may see an
  allocation fail for a moment.  It is a kept log, not a gate stage.

## The owner's readings (2026-12-01)

The plan asked two questions before execution; the owner's answers are
recorded in `09-CONTEXT.md` and the plan stands on them.

- **The reference count's home (D-17): an ordered map.**  "Make it a
  `BTreeMap`" — the same table, one commit on both arches, no new module
  and no unsafe (task 3).
- **The reading of "lock-free throughout" (D-18): the first
  appearance's, not the structure's.**  "a first appearance takes no lock
  unless the table must grow; while it is growing, that is one locked
  step per four appearances" — as planned.  A lock-free growing table is
  not this plan's.
