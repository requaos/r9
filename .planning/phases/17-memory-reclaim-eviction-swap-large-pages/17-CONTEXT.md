# Phase 17: Memory Reclaim — Eviction, Swap and Large Pages - Context

**Gathered:** 2026-12-01
**Decided:** 2026-12-01 — the owner answered eighteen questions in
five rounds (D-01 to D-18); the three plans come next.  Four went
against the recommendation and say so: D-05, D-07, D-08 and D-16.  Two
proposals the plans made were accepted the same day (D-19, D-20).

The owner's word that started the phase: `docs/shared-segment-plan.md`
"is foundational to our goals" (2026-12-01), then "consider the swap
implementation plan in `docs/two-tier-swap-subsystem-plan.md`" with the
two recommendations of the same day — the clock sweep with a smaller
reverse map, and 2 MiB pages built as allocation, not collapse — and
"Ask me questions to cover these decisions so we can build a fast,
efficient and highly capable implementation plan toward our goals."

Every fact below was read in `main` at `503e232` the day it is dated.
The two documents under `docs/` are the owner's; they were aligned to
this code and to these decisions in the same change as this file, and
where they still differ from the code this file says so.

## Phase Boundary

The roadmap's goal: "Anonymous memory can be reclaimed under pressure
without a fault failing — the page cache chooses its victims by a clock,
anonymous pages page out to compressed RAM and, later, to a block
device, and dense shared segments run on 2 MiB pages — on q35 and virt,
at two CPUs."

Six requirements, MEM-19 to MEM-24 in `.planning/REQUIREMENTS.md`:
the clock sweep (19), the kernel-process primitive (20), swap at 4 KiB
(21), `#c/swap` (22), epoch-invalidated page-out (23) and the 2 MiB
block class (24).  Depends on Phase 5's memory pools (at their fourth
stop) and on plan 09-05b's segment object.  It runs beside Phase 9,
whose remaining plans wait: the owner paused the std's path for it.

**In, by plan:** 17-01 the sweep in the page cache; 17-02 swap at
4 KiB — the kernel process, the epoch, the swap index, the compressed
RAM store with a checksum per unit, page-out and page-in, the pager,
`#c/swap`; 17-03 the 2 MiB block class in the allocator, the adaptive
promotion and whole-block swap.

**Out of this phase** (by decision): a userland pager daemon (D-05);
swap to a file server (D-02, with the block tier, when Phase 13's
driver lands); authenticated swap on disk before the std is finished and
factotum is written in Rust (D-12); a board or the third architecture
(D-04); deferred-invalidated translations on an explicit unmap (D-08);
compaction of fragmented blocks, a swap header, hibernation.

## What exists today, in one paragraph each

**The page cache and its evictor.**  `port/src/pagecache.rs` caches
only re-readable image pages (shared text and untouched data); every
operation, lookups included, runs under `PAGE_CACHE` (Rank 20).  A
victim is chosen from a `droppable` FIFO queue: `evict_one`
(`pagecache.rs:655`) pops and re-pushes the whole queue to find a page
nobody maps, with a reverse-map lookup per entry, then offers the mapped
ones oldest first.  The arch evictor (`evict_user_frame`, x86_64
`proc.rs` ~873) runs under that lock, takes `PROC_TABLE` (50), clears
every holder's leaf, drops the records, and the caller then waits one
IPI round (`request_shootdown`, `port/src/smp.rs:764`) before the frame
is freed.  The module's own comment records the failure: under sustained
pressure the FIFO picked one hot page every round — more than 370,000
refaults of one page.

**The Flattened TPHT's header.**  `ds/src/tpht/flattened.rs:100-119`:
64 bytes, exactly full — seqlock, two masks, sixteen 16-bit quotients,
sixteen tiny pointers, and `clock_nibbles`, one `AtomicU64` holding
sixteen 4-bit counters, "initialised to zero and otherwise unused"
(`flattened.rs:23-26`).  The page cache is a `GrowingTpht` over it on
`FrameStore`: 64 blocks to start, banks and doubling at 85% from 256
blocks (`Growth::CACHE`, `growing.rs:136`).

**The frame allocator.**  `port/src/palloc.rs`: four Roaring pools
(dirty, clean, active, pinned); `Evictable = Dirty \ (Pinned ∪ Active)`;
a High-Water target of about 15% clean, a size and not a share of RAM on
a large machine; `alloc_clean` (`palloc.rs:741`) drops `PAGE_ALLOC`
before it calls the arch evictor.  The High-Water Pager's refill
(`refill_clean_pool`) is called once, at boot (`x86_64/src/pagealloc.rs:275`,
`aarch64/src/pagealloc.rs:106`).  `SuperpageResidency`
(`port/src/superpage.rs`, MEM-08) — 512 residency bits in one cache line
per 2 MiB window — exists and nothing uses it.

**No kernel process, and a fault path that never blocks.**  "r9 has no
kprocs by design" (`port/src/devip/phyadapt.rs:49`); no sleep anywhere in
`x86_64/src/fault.rs`; "the trap-context pager must never RPC"
(`port/src/devmnt.rs:1416`).  Half a primitive is already built: under
`dev_churn`, both architectures have `seed_kernel_context(proc, entry)`
(x86_64 `proc.rs:2671`, aarch64 `proc.rs:2347`) — a table slot, a stack
from the arena, a context the scheduler's one switch enters — and the
pipe's arch hooks `block` / `wake` park a process mid-syscall and ready
it (`port/src/devpipe.rs:133-144`, `ProcState::Blocked`).

**Shootdowns and ticks.**  One claim at a time, one sequence number,
`SHOOTDOWN_ACK[cpu]` per CPU; `poll_shootdown_if_pending` flushes and
acks.  No PCIDs (x86_64 `proc.rs:753`) and no ASIDs (aarch64
`vm.rs:866`), so every table reload flushes all of a process's
translations: `switch_cr3` (x86_64 `proc.rs:1036`), the TTBR0 switch with
its `tlbi` (aarch64 `vm.rs:858`).  The tick is 100 Hz on x86_64
(`timer.rs:275`), 1,000 Hz on aarch64 (`timer.rs:23`).

**Anonymous memory.**  Private anonymous pages are `Bss`, `Tos`, `Stack`
and the brk family, paged in by `page_in_zeroed` and recorded in the
process's mapping log (`ProcLog`, `port/src/proclog.rs`); they are never
in the page cache and never evicted.  A shared-class attached segment is
one object with one page map (`{offset → frame}`, plan 09-05b); every
frame is counted in `SHARED_PAGES`, a `BTreeMap<u64, usize>` (D-17 of
Phase 9).  A fork with RFMEM shares a page (`rfork_share_mapping`,
x86_64 `proc.rs:3895`, same address in the child); a fork without it
copies every page eagerly (`rfork_copy_mapping`, `proc.rs:3918`).

**No block device, and no swap.**  There is no `#S`, sd or NVMe driver;
`port/src/virtio.rs` is the transport with virtio-net as its only
consumer.  Storage is Phase 13.

**The donor's interface** (Harvey `c697666b`, read through `git show`):
`#c/swap` (`port/devcons.c:622`) reads a status block whose fifth line
is `N/M swap` in pages (`:913-926`); a write of `start` kicks the pager,
a write of a decimal fd attaches the swap channel, hostowner only
(`:1094-1110`); `boot.c:361` writes `start` at boot; `port/swap.c:119`
is the pager, a kproc; at exhaustion it kills the largest process
(`killbig`, `swap.c:180`).

**The two documents.**  Read in full the day each appeared.  The swap
plan (863 lines; it stops mid-sentence at its Step 4) is a sound LZ4
block codec with 16-bit offsets and a two-tier store; the list of what
its text says that the code contradicts is in plan 17-02's "What the
plan's text gets wrong".  The shared-segment plan's nine discrepancies
are in plan 17-02 and 17-03 the same way.

## Decisions (the owner's, 2026-12-01)

Each was put as a question with a recommendation; the owner's answer is
the decision.  Four went against the recommendation and say so.  The
numbers are this phase's own, as the other phases' contexts number
theirs; another phase's decision is named with its phase.

**D-01 — All anonymous memory may be paged out.**  Shared segments and
private anonymous pages — bss, brk, stack, Tos, and pages shared through
`rfork(RFMEM)`.  File-backed pages keep today's rule: a clean page is
dropped, a written page leaves the cache.

**D-02 — The compressed RAM tier is built now; the block seam is designed
now and the disk tier lands with Phase 13's driver.**  Tiers 0 and 1 of
the swap plan (an inline pattern for a constant page, LZ4 into size
classes), plus the block-device trait and the handle layout.  Not taken:
pulling a virtio-blk driver forward; swap to a file server; all three
tiers at once.

**D-03 — Swap is configured through `#c/swap`.**  The donor's file and
the donor's verbs: a status block to read, `start` to kick the pager, an
fd to attach a device.  A boot token sizes the compressed pool.  No new
syscall number.

**D-04 — The gates cover q35 and virt.**  Under KVM at `-smp 2`, like
every gate.  raspi4b builds (`aarch64/lib/config_raspi4b.toml`) and has
no gate; riscv64 is not in this phase.

**D-05 — Three contexts may page out and page in.**  *(Against the
recommendation of the fault path alone.)*  The faulting process
compresses victims itself, as the evictor runs today; the idle loop may
top up toward a high-water mark; a fault may sleep on a local block
device's completion; and there is a kernel pager process.  Not taken: a
userland pager daemon.  **The kernel pager process reverses "r9 has no
kprocs by design"** (`port/src/devip/phyadapt.rs:49`, `netif.rs:21`),
which the net code was written around; this decision is the recorded one
that rule asked for.

**D-06 — A 2 MiB block-class page leaves and returns as one unit.**  512
independently compressed 4 KiB units, restored together into a fresh
aligned block; a small reserve of free blocks keeps that possible.  No
partial residency, no demotion for swap.  Not taken: demote at the first
page-out (the block never re-forms); blocks never swap (a machine of
huge segments runs out of memory with swap attached).

**D-07 — A swapped page's handle lives in a separate cold swap index.**
*(Against the recommendation of the handle in the page's own record.)*
The plans' shape: an evictable page cache swept by the clock, a swap
index for swapped pages, and resident and swapped bitmaps per segment.
Two lookups on a swap-in fault, three structures to keep consistent.
The index's table is the plans' to name in the letter and this phase's
to choose in the structure: see "Specific ideas".

**D-08 — Three layers are purged before a frame is overwritten or
returned to the clean pool; explicit unmaps eager, page-out by epoch.**
The owner's own formulation, not one of the two offered: "the software
PageCache (Flattened-TPHT), every attached process's hardware page table
(CR3 / TTBR0), and every CPU core's hardware TLB — strictly before pfn
can be overwritten or returned to free_clean.  Because explicit syscalls
require immediate address-space visibility while background eviction
does not, r9 pairs eager shootdowns on synchronous unmaps with zero-IPI
generational epoch quiescence on pageout."

**D-09 — The pager is background; the fault path falls back.**  The pager
keeps free frames above a high-water mark and does all disk-tier I/O.  A
fault that finds no frame compresses a bounded batch itself, then fails
as today.  Not taken: everything through the pager; the kernel process
for the disk tier only.

**D-10 — The faulting process loses pages first.**  A fault under
pressure scans the faulting process's own anonymous pages before
anyone else's; the pager goes round-robin over processes and segments in
proportion to what each has resident.

**D-11 — The compressed pool is a size, like the clean pool.**  A boot
token in bytes with a default by machine class, never a share of RAM.
Not taken: the swap plan's cap of 20% of RAM (20 GiB on a 100 GiB
machine); a share with a ceiling.

**D-12 — A checksum in every unit now; authenticated disk later.**  A
32-bit CRC in each compressed unit, in RAM and on disk.  ChaCha20-
Poly1305 per unit on `#S` "needs to wait until after we get the
in-memory stuff done, finalize the rust std lib for r9 and get factotum
written in Rust.  That is when we can exercise the virtio-blk and other
stuff that having a key source will unblock for 9p2000.aead" (the
owner).  Not taken: the plan's XOR keystream scrub; nothing.

**D-13 — A process that faults with every tier full is killed.**  Today's
shape — the fault ends the process — with the error string naming the
tier that filled.  *(The donor kills the largest process instead,
`killbig`; not followed.)*

**D-14 — A window earns a block at its 64th fault.**  A 2 MiB window of
a shared segment starts at 4 KiB; its 64th fault takes a block, copies
the pages so far and maps one leaf.  Dense segments get blocks after an
eighth of their faults; sparse ones never pay.  No ABI change.  Not
taken: a `segattach` hint (an ABI addition); always at the first touch
(512 times the working set for a sparse segment); the hint and the rule
together.

**D-15 — The order is the sweep, then swap, then blocks.**  Three plans.
The clock sweep in the page cache first; swap at 4 KiB on it; the 2 MiB
block class on working swap.

**D-16 — A general kernel-process primitive, not a pager alone.**
*(Against the recommendation of a dedicated pager.)*  Kernel-process
creation other kernel workers can call later — a 9P swap ring reader,
the loopback reader the net code replaced in a synchronous seam.

**D-17 — The records live in a phase of their own.**  This directory,
under v3.2 after Phase 9, with plans 17-01 to 17-03.  No existing phase
or number moves.

**D-18 — The two documents under `docs/` are committed with the plans,
aligned first.**  The owner: "Commit them with the plans, but first fix
them so they align with the code as it is now and the decisions I have
made."

**D-19 — The three lock ranks are placed: `SwapStore` 55, `SwapIndex` 56,
`PageOut` 57.**  *(The owner, on the plans' proposal: "accept the
proposed locks", 2026-12-01.)*  As plan 17-02's section H stood: above
`ProcTable` (50), below `RunQueue` (60); no two of the three nest;
`PageOut` → `PageAlloc` (70) is the drain's order.  They enter the rank
table (`port/src/smp.rs`, SMP-12/D-26) with the first diff that needs
one, and no other rank moves.

**D-20 — The compressed pool's defaults: up to 4 GiB of RAM 256 MiB, up
to 32 GiB 1 GiB, above 4 GiB.**  *(The owner, on the plans' proposal:
"accept the … proposed zram defaults", 2026-12-01.)*  The `zram=<size>`
token overrides them; a size, never a share (D-11).

## Specific Ideas

**The sweep (plan 17-01).**  The nibble protocol: a slot's counter is 15
when its entry is last touched, 7 when it is inserted, 0 when removed.
A touch is one atomic read-modify-write on the header word, and only
while the counter is below 15, so a hot entry stops writing after its
first touch a cycle.  A sweep is one writer section on the block: the
lowest counter among the occupied slots names the coldest entries, then
every occupied slot ages by one.  The page cache holds its lock for
everything, so the two-phase claim the lock-free tables need is a plain
removal: pick, check pinned and live outside, remove, let go of the lock,
tear down, take it again to finish.  The cache table stops doubling at a
cap of one block per twelve managed frames and sweeps in place there;
below the cap it grows as today, so a small cache never evicts early.
A block is never full of hot entries without all sixteen being hot, and
then any choice is wrong: the sweep takes the lowest and the gate's
refault counters say what that costs.  The reverse map of the page cache
stays — a text page is mapped by every process running the image, which
is the multiply-mapped case; what shrinks is that private anonymous
pages never get one (17-02).

**The epoch (plan 17-02).**  `request_epoch` bumps the sequence under
the claim and sends nothing and waits for nothing; the caller flushes its
own translations and acks for itself.  A CPU acks when it reloads its
tables (a context switch is a full flush on both architectures) and at
its tick.  A frame freed by page-out waits in a quarantine until every
CPU's ack has passed its sequence: at most one tick — 10 ms on x86_64,
1 ms on aarch64.  The eager round stays for explicit syscalls and for
the fault path's own reclaim, which needs its frame now.

**The kernel process (plan 17-02).**  `seed_kernel_context` lifted out of
`dev_churn` on both architectures and made a creation: a table slot, a
stack, a table with the kernel half alone, a context that enters `entry`,
and a flag that says no ring 3 ever follows.  Block and wake are the
pipe's hooks made general.

**The swap index (plan 17-02).**  The plans name `ChainedTphtOverflow`.
It is fixed at construction: 255 nodes a bank, `BanksFull` when they are
gone, and a 4 GiB pool whose pages compress to 128 bytes needs 32 million
nodes before the first page is stored.  This phase builds the index on
the growing frame-backed table every other r9 table is — two frames to
start, lock-free reads, doubling at 85% — with a key of 64 bits and a
one-word value: the handle.  The structure is this phase's choice under
D-07's decision, and the owner is told it differs from the plans' letter.
The key: `1 | gen:15 | slot:16 | vpn:32` for a shared segment's page, as
the shared-segment plan packs it, and `0 | slot:12 | gen:16 | vpn:35` for
a private page — its address space's slot and a generation it gains for
the purpose.

**Page-out and page-in (plan 17-02).**  A page-out is compress, index,
record out, leaves cleared, epoch, quarantine; a page-in is the record's
miss, the index's hit, a frame, a decompression, the checksum, the
record back.  Selection walks a process's mapping log or a segment's
page map from a hand and reads the hardware accessed bit for the second
chance, so the fault path gains no work.  Swapped pages are counted in a
Roaring bitmap per owner — exit, release and `segfree` drain by it.  A
page two processes share through RFMEM is the last task and its own
gate: a fork without RFMEM copies eagerly and a swapped page has no
record, so a child's copy walk cannot see it — aliases with a count on
the slot, and for RFMEM sharers a resident tag the other sharers find.

**The blocks (plan 17-03).**  `SuperpageResidency` is the allocator's
record of which 4 KiB frames of a 2 MiB window are taken — the structure
MEM-08 built for this and nothing uses; a block is free when its line is
zero.  One record in the segment's page map names a block.  Promotion
copies at most 63 pages and ends in one shootdown; a whole block pages
out as 512 units whose handles live in one 4 KiB frame, a block's
handle table; demotion happens only when a `segfree` cuts a window, in
place, on the same frames.

## Deferred Ideas

The idle loop's top-up (allowed by D-05; the pager is runnable whenever
memory is below its target, so an idle CPU runs it — not built unless a
gate shows the pager starving).  A disk tier and its discard; swap to a
file server over a dedicated ring; authenticated disk units (D-12);
compaction of fragmented blocks; a swap header; read-ahead of 4 KiB
pages by clustered slots; a `segattach` hint for dense segments (D-14).
The `#c/swap` attach verb answers "no block device" until the driver
lands.

## Canonical References

- The two documents: `docs/shared-segment-plan.md`,
  `docs/two-tier-swap-subsystem-plan.md` (the owner's, aligned
  2026-12-01).
- The kernel as it stands: the anchors above, each read on `503e232`.
- The donor: Harvey `c697666b`, `sys/src/9/port/devcons.c`,
  `port/swap.c`, `boot/boot.c`, read through `git show` only.
- The decisions this phase stands on: Phase 9's `09-CONTEXT.md` (D-16
  the segment object, D-17 the count's home, D-18 the lock-free first
  appearance); Phase 5's D-14 and D-15 (what may be dropped), MEM-08,
  MEM-10, MEM-14 to MEM-16.
- Policy and audit: `UNSAFE-AUDIT.md`, `.planning/PROJECT.md`,
  `.planning/STATE.md`, the rank table (`port/src/smp.rs`, SMP-12/D-26).

## Research must confirm (before each plan)

1. For 17-01: the mem-pressure gate's evictor counters today, as the
   baseline the sweep is measured against; the `dev_churn` tests that
   cover `seed_kernel_context`, and whether any asserts on the queue.
2. For 17-02: where a process-table slot is given back (the generation's
   one bump); on aarch64, what a kernel-only table is at a context
   switch; that `block()` from a fault's trap frame resumes through the
   same switch; the CRC32C instruction's presence on the gate CPUs of
   both architectures and the software fallback's cost.
3. For 17-02, the fork: the RFMEM share arm's bookkeeping when a page
   returns from swap; what `exec` frees of anonymous memory today.
4. For 17-03: the `SharedSegment` slot count (the key's sixteen bits);
   x86_64's `pml4_leaf_slot` callers against a 2 MiB leaf; aarch64's
   `map_to` with `PageSize::Page2M` at a user address.
5. For all three: the lock ranks are settled (D-19); the rank table
   gains those three entries and nothing else.
