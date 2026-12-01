# Plan 09-05b — Lazily shared segments: summary

**Status (2026-12-01): EXECUTED and committed on `main`, not pushed.**

`origin/main` was `f046fa8` when the plan started (pushed at the owner's
"go ahead and push"); `main` now holds, in order: `72977c6` task 3;
`1f1f1c3`, `cf86e42`, `9611cff` the three approved diffs; `e35cfe0`
x86_64's kernel side; `706b16c` the leg; `48f803d` aarch64's kernel side;
`7c7681b` the records; `4db70a8` the move's first pass holding the block
(the owner's "I approve the diff"), and `4f82779` the two clippy warnings
that diff carried (ds at its two again).  Verified again on that shape:
  the std gate twice under KVM and once under TCG at forty stages; x86_64
  smoke, net-smoke and churn; aarch64 smoke and net-smoke; Miri on `main`
  itself — the four concurrent tests with all sixty-four seeds and the
  whole growing module with seeds 0..32, nothing undefined, nothing
  failing.

## What was built

A shared-class attached segment is one object with one page map — the
donor's `Segment` — instead of a list entry whose every page the fork
materialised (plan 09-05's `9c8411e`).

- **The table** (`ds/src/tpht/growing.rs`, `1f1f1c3`): the steps take
  `&self`, the consumer's lock being the exclusivity; `insert_in_place`
  answers `Now`, `There(value)` or `Full`; **a published table never
  moves and is not owned again until it is freed** — `Slot::take` hands
  the pointer on as a `Retired`, whose drop is the one `Box::from_raw`.
  `ds/src/tpht` holds two unsafe items before and after.
- **The log** (`port/src/proclog.rs`, `cf86e42`): `get_or_insert(&self,
  record)` places on the home block under a reader ticket, and on `Full`
  runs the structural loop `insert` runs (`make_room`); the page cache's
  freed lists hold `Retired`.
- **The handle** (`port/src/attach.rs`, `9611cff`): `SharedId { slot:
  u16, generation: u32 }` on `AttachedSeg.segment`.
- **The count's home** (`72977c6`, D-17): `SHARED_PAGES` is a
  `BTreeMap<u64, usize>` on both arches; a hundred thousand pages cost
  0.04 s where the `Vec`'s scan took 7.1 s.
- **The kernel side** (`e35cfe0`, `48f803d`): `x86_64/src/sharedseg.rs`
  and `aarch64/src/sharedseg.rs` — a slot table (`segshared`, `VmShared`,
  never nested), each slot a generation and a `ProcLog` from a page's
  offset to its frame, frame-backed as a mapping log; the first touch
  through the map; `segfree` for every holder; the release at the last
  handle; `segattach` takes a slot for a shared class; `segdetach`, exec
  and exit give the handle back; the fork's sweep deleted on both.
- **The leg** (`706b16c`): `segshare`, the chain image's third r9-built
  member — a 2 GiB shared segment on the std gate's 1 GiB guest, attached
  and forked; cross-writes; a `segfree` by the child that the parent
  sees; the parent's detach; the child's pages after it; ten stages.

## The reference protocol (as built, both arches)

A shared segment's frame is counted in `SHARED_PAGES`: the segment holds
one reference a page, each mapping one.  **Every count is taken or given
under the `rfmem` lock, each with a look at the page map:**

1. The first touch takes a frame (zeroed by the seam on x86_64, through
   the kernel's alias on aarch64), counts it for the segment and for its
   own mapping *before* the map can name it, and places the record
   lock-free.  A touch that finds the page there takes its mapping's
   reference only while the map still names the frame it saw.
2. `segfree` takes each record of its span out and gives the segment's
   reference back in one section — no touch after it can take a reference
   on a frame the free is about to give.  Then every holder's leaf and
   record go under `PROC_TABLE` (the evictor's first phase), one
   shootdown follows, then the mappings' references.
3. A touch whose mapping lands after a free passed under it finds the
   record gone at one re-check after its own record is published, undoes
   the mapping with its reference, and touches the page again (D-16).
4. A release scans the process table under `PROC_TABLE`; a scan that finds
   no holder is followed — with no lock held — by the take and the drain
   of the map, and a kernel line says what went back.

## Verification

- **RED** (`09-05b-RED.log`), on `72977c6`: `segshare: rfork failed:
  fault: phys page alloc failed` — the fork materialised the segment until
  the allocator refused.
- **GREEN**: the std gate twice under KVM and once under TCG, forty
  stages each (thirty + the leg's ten); on the same kernel x86_64 smoke
  38, net-smoke 47, churn and services; aarch64 smoke 30 and net-smoke 41
  under TCG; the host legs — check, the four clippy legs at their counts
  (port 43, x86_64 17/32/55, aarch64 51), 1,459 tests, aarch64's 90 and
  106 under qemu.
- **The table**: `ds` 97 tests; its module 1,500 times under load; Miri
  over the `tpht` module with every one of the sixty-four seeds (in four
  chunks of sixteen — all sixty-four at once outgrow this host's 30 GiB
  and the run dies silently at sixteen minutes) and the slab with
  sixty-four: no undefined behaviour, no failing seed — **with the move's
  first pass holding the block** (the worktree's `08bdf23`, `main`'s
  `4db70a8`: the same two files, byte for byte).
- **UNSAFE-AUDIT**: `ds/src/tpht` 2 → 2; `x86_64/src/sharedseg.rs` +1
  production block (the shared reference from the slot's box), 3
  test-only; `aarch64/src/sharedseg.rs` +3 production (the same, the
  zero through the alias, the `map_to` of an empty entry), 1 test-only.

## Findings (each cost a round trip)

1. **`Slot::take` freed the table's box inside the step.**  It moved the
   table out and dropped the box at once, while a lock-free reader on
   another CPU could hold a `&Table` into it — the reader tickets delay
   the frames' free, never the descriptor's.  The debugger caught it as a
   misaligned pointer in the shard's `header()` (one run in eight of the
   every-CPU test).  A latent use-after-free in every step of the mapping
   log and the page cache since the table landed; fixed by `Retired`.
   Miri then rejected the first shape of the fix — `Box::from_raw` inside
   `take` re-claims unique ownership while a reader holds a reference
   (Stacked Borrows) — and was right: the box is claimed in `Retired`'s
   drop, which the consumer runs after the readers leave.
2. **A move's first pass read the block as a seqlock reader** — a snapshot
   under no lock — and the second pass took out every entry the block held
   when it came.  A lock-free insert could land between the two: taken out
   uncopied, and its own check missed the step (nothing ordered the
   mover's generation store before the inserter's check load; a store
   buffer allows the same read).  Miri showed it as a key the every-CPU
   test could not find (seeds 16 and 35: copied 8, removed 9).  Fixed by
   `for_each_in_block_held` (`4db70a8`, approved); Miri with every
   seed after it.
3. **Two atomics read in sequence, each honest, the pair wrong.**  The
   slot read empty in the middle of a step's swap, then the generation
   read even after the step had ended: `unreachable!`.  Found by Miri's
   seeds in the new placement; one re-read after an even generation.
4. **A lost placement's count stayed on** when the next run asked for room
   instead of placing again — three in three hundred under load; clean
   over 1,500 after.
5. **`remove` counted an entry twice** when a step ran under it; **a move's
   second pass asserted an entry was still in the old block**, which a
   lock-free removal may have taken.  Both fixed beside, with tests.
6. **The rank check on the first boot**: "holds proc (50); requested
   segshared (30)".  Locks nest in strictly increasing rank; the scan and
   the take are two sections now, safe because a holder in flight has a
   parent in the table.
7. **A lock node reused on a second queue** in `release` corrupted the MCS
   queue under contention (a hang in the parallel tests, read under the
   debugger).  Every lock has a node of its own.
8. **A consumer that never steps floods the new table's banks**: my first
   test consumer reacted only to "make room"; a replacement left waiting
   let 2,371 entries into a 128-block table whose 510 overflow nodes
   filled, and the move's `expect` fired.  The protocol steps when a step
   is due, as the mapping log always did; the test consumer does now.
9. The leg's gate patterns: the child's marker prints `0xbeef0700`; the
   big segment's release counts four pages, not three — the parent's read
   of the freed page is a touch, and a fresh zero page.
10. Test slips of mine, each caught by an assertion: a `Retired` handed
    back per CPU needs every CPU out before any is freed (an `Out` guard,
    so a panicked CPU does not hang the others); a fork's test claimed
    the frame count did not move (the fork's own tables); a test helper
    multiplied a byte offset by 0x1000 again and two tests collided on a
    frame number (the task-3 `share_new` assertion was right to shout).

## The fork sweep's story

Plan 09-05 (2026-11-30) built `segattach` with shared-class segments as
list entries whose pages were demand-zero at the first touch.  Its gate
then measured that after a fork, a child's write into a page neither
process had touched was its parent's to miss: each process faulted the
page in privately, because nothing tied the two entries together — the
kernel had no segment object.  segattach(2) says a shared segment "is
inherited by the children of the attaching process and remains untouched
across a fork", so the whole segment had to be shared, not only the pages
resident at the fork.  The fix that shipped (`9c8411e`) materialised
every untouched page at the fork, as the RFMEM bss sweep does: correct,
and the comment said what it cost — the fork's price was the segment's
size, and a lazily shared segment object was "a later design".  The leg
of this plan made that price visible: on a 1 GiB guest a 2 GiB shared
segment could not be forked at all.  The sweep is deleted on both
architectures now: the child's list carries the handle, the log walk
shares the pages resident in the parent, and a page neither has touched
appears at its first touch by whichever holder touches it.

## Open

- A push of the ten commits needs its word.
- aarch64's shared-segment leaf paths have no gate until plan 09-14 (D-13);
  aarch64 has no host page tables.
- Not release-gated: the quick gate and the net gates (as before).
