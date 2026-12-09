# Phase 13: Storage Engine and Cluster Permission Suites - Context

**Gathered:** 2026-12-07, for its first plan alone (13-01).  The
phase's other work — the engine, the permission suites, the scale — is
not planned yet; this file records what plan 13-01 rested on and what it
decided, and is extended when they are.

**Decided:** 2026-12-07 — the owner's word that pulled the block device
forward, a plan approved with its two defaults (D-01 and D-02), and, at the
landing, the deferral of four findings and the fourth's fix (D-06).  D-07
(2026-12-08) is the owner's standing word at plan 06-01's landing and three
decisions.

The owner's word that started the plan (2026-12-07, after plan 09-18
was landed and pushed): "I'd like to push main and then since were going
to work on std::od::fd, then we might want to implement virtio-blk
first, so we can actually persist to block storage via qemu/kvm
attached storage."  So the phase's first work is not the engine but the
device under it: a guest that keeps its bytes across a kill.

Every fact below was read in `main` at `d5ebd72` on 2026-12-07.

## Phase Boundary

The roadmap's goal: "Storage is content-addressed by BLAKE3 with
deduplication, snapshots and garbage collection, the cluster's
permission, lease and federation behaviour is verified on a 12-node
testbed, and the engine is sized for the owner's target."  Nineteen
requirements in `.planning/REQUIREMENTS.md` when this plan began:
STOR-01 to STOR-07 (the engine), STOR-08 to STOR-13 and SCALE-03 (the
owner's target, set 2026-11-27), PERM-01 to PERM-05 (the suites).  It
depends on Phase 5, Phase 6 and Phase 12.

**In, by plan:** 13-01, virtio-blk and `#S` — the block device the
engine and swap's disk tier will stand on: executed 2026-12-07 on the
branch `plan-13-01-virtio-blk` (its kernel half shown first as one diff for the owner's word, `13-01-DIFF.patch`; landed on `main` 2026-12-07 at the owner's word, "let's get everything into main and then push").  It adds a twentieth
row, **STOR-14** (the block device), and carries the storage half of
STOR-13.  The engine, the permission suites and the scale work are
unplanned.

**The owner's target for storage (SCALE-03, STOR-08 to STOR-13)** is
met in part by this plan and says where: a device's BAR and its DMA
above 4 GiB on a large machine (STOR-13's storage half, by the
high-frames gate).  The plan's six deferred kernel fixes — four findings
of the plan and two of plan 09-19 — are built and verified (2026-12-08) on the
branch `plan-13-deferred-fixes` over `main` at `2e47428`
(`13-01-DEFERRED-SUMMARY.md`; the kernel half one diff,
`13-01-DEFERRED-DIFF.patch`), and landed on `main` on the owner's standing word (D-07), the same day.
The store's own size, its names and its large
directories are the engine's plans.

## What the first plan found before it planned (2026-12-07)

Measured on QEMU 11.1.2, on the gates' machine shape (the gate's NIC,
then one 64 MiB raw disk), before any kernel booted with a disk:

| Machine | Slot | `virtio-blk-pci` | `-non-transitional` | INTx | BARs |
|---|---|---|---|---|---|
| x86_64 q35 | 3 | `0x1001` | `0x1042` | INTA (GSI 23 by `root_route`) | BAR4 mem 16 KiB, BAR1 mem 4 KiB, BAR0 I/O 128 B (transitional only) |
| aarch64 virt | 2 | `0x1001` | `0x1042` | INTA (SPI 5 in the DTS) | same |

Read in `main` at `d5ebd72`:

- `port/src/virtio.rs` was modern-only and INTx-only; its ring was
  net-shaped (two-descriptor chains, a 12-byte header) and `negotiate`
  took one fixed net mask.
- Both arch drivers knew one device and one IRQ arm; aarch64's walk
  stopped at the NIC.
- The kernel had no `#S`.  `port/src/swap.rs` carried an unattached
  block seam.  No gate attached a `-drive`.
- The queue is 256 entries (the device's `queue-size` property, the
  transport's `MAX_QSIZE`).
- **Not measurable before the first bind:** the host's features.
  `x-query-virtio-status` makes this QEMU abort.  The first bind's
  line was the first reading, and the same on both architectures:
  offered `0x10130007e54`, negotiated `0x100000a00` — the driver takes
  VERSION_1 (32), FLUSH (9) and CONFIG_WCE (11), and refuses every
  other bit: SEG_MAX, GEOMETRY, BLK_SIZE, TOPOLOGY, DISCARD,
  WRITE_ZEROES and the rest are offered and not taken.  RO (5) is not
  offered: the gates' disks are writable.
- qemu virt's device tree gives a disk's INTA the SPI `3 + slot mod 4`,
  so a later slot is not a higher number: the NIC at slot 1 has INTID
  36, the disks at slots 3 and 4 have 38 and 35.

## Decisions

- **D-01 (2026-12-07): both device ids, through the modern interface.**
  A default taken at planning (its question went unanswered) and
  approved with the plan.  The transitional `0x1001` offers the same
  modern BARs, and the owner's own mesh test plan uses plain
  `virtio-blk-pci`.  Modern-only (`0x1042`, as the NIC is since its
  D-03) was the alternative.
- **D-02 (2026-12-07): the plan's scope is the driver, `#S` and the
  persistence gate.**  Swap's disk tier (MEM-22's fd attach) and a
  filesystem are their own plans.  Harvey's `kfs` is not built in the
  supply on this host and is in no manifest.
- **D-03 (2026-12-07, written in the plan): the cache.**  CONFIG_WCE,
  when offered, sets the device's write-back byte to 0 — write-through,
  since Plan 9 has no fsync and `#S` is where a guest keeps what must
  survive a kill.  Without CONFIG_WCE a FLUSH follows every write.  A
  disk that offers neither is refused: nothing could promise that its
  writes persist.
- **D-04 (2026-12-07, the owner's standing rule applied to this plan):**
  the kernel half (`port/`, both arches, their config TOMLs) goes on its
  own branch and is shown as one diff (`13-01-DIFF.patch`); it lands at
  the owner's word.  The gate side does not wait for it.  Nothing is
  pushed without a word.
- **D-05 (2026-12-07, taken in the plan):** one transfer at a time a
  unit, and 4 KiB of bounce a request — the cost measured in the gate
  under KVM and TCG and recorded, not optimized (`13-01-SUMMARY.md`).
- **D-06 (2026-12-07, the owner, at the landing):** four kernel findings the plan reported are deferred to after factotum lands, and the fix of the fourth is approved in shape for the same time — "We do want to address these at some point, perhaps after factotum lands" and "excellent, I like that plan to fix errors, let's do that after factotum lands" — the union directory's listing, errstr(2)'s write half, `#c/sysname` and namec's walk refusals (`deferred-items.md`: each with its mechanism, the donor's own behaviour and the fix's shape).
- **D-07 (2026-12-08, the owner, at plan 06-01's landing):** the standing
  word "land factotum branch onto main and push, don't run verify-all.sh
  until after the four Phase 13 deferred kernel fixes land. Don't ask for
  my approval to land the four deferred kernel fixes into main and pushing.
  Leave `USER-05` unticked until `aarch64`. Before you start on the deferred
  items, list for me the remaining Phase 9 steps" — and, on that list, with
  the two kernel findings of plan 09-19 that stood beside the four, three
  decisions: "1. aarch64 factotum and USER-05 tick should all fold into
  09-14. 2. Make sure STD-04 follows what is actually built. 3. the
  unmount findings do join the fix list. Let's get started".  So D-06's four
  are six — the list is `deferred-items.md`'s items 1 to 6 — and they are
  built, each its own commit and red first, on the branch
  `plan-13-deferred-fixes` over `main` at `2e47428` (`0711c42` to `c6c1c66`;
  `13-01-DEFERRED-SUMMARY.md`, `13-01-DEFERRED-RED.log`, the kernel half one
  diff in `13-01-DEFERRED-DIFF.patch`); they land on `main` and push on that
  standing word the same day, without asking, and the landing pass
  `verify-all.sh` ran green on the landed tip after them, the same day.  The second and third decisions are records: REQUIREMENTS'
  STD-04 line reads as built (`rfork(RFPROC|RFMEM|RFNOWAIT|RFSTACK)`, the
  descriptor group shared — its tick stays the owner's), aarch64's Rust
  factotum and `USER-05`'s tick are plan 09-14's, and 09-19's three pinned
  kernel findings are marked fixed where they stood as open.  Two things in
  the namec fix are not the shape D-06 approved and are the owner's to keep
  or undo, both put to them in the summary: the `devmnt` walk passthrough,
  which the word was to ask about again, and a union's trying every member
  on any refusal, as the donor does.  One sentence of the fourth item's
  text was wrong and is corrected in place, dated.

## The donor

Harvey's `sys/src/9/port/devsd.c`, read whole: the flat tree (`sdctl`,
`sdF<n>/ctl`, `sdF<n>/data`, named partitions), the qid packing,
`part`/`delpart`, the `ctl` text and `sdbio`'s arithmetic are
transcribed from it with line citations in the code.  It is kernel C
and is not run here; the oracle that runs is the disk image itself,
compared byte for byte with a model the gate builds on the host.  Its
`sdvirtio.c` drives the legacy interface, so only its SD-level
semantics are taken.

## Where the records are

`13-01-PLAN.md` (the plan as approved), `13-01-SUMMARY.md` (what was
built, how it was verified, what it found), `13-01-RED.log` (every red
with its provenance), `13-01-DIFF.patch` (the kernel half as one diff).  Of the deferred fixes
(2026-12-08): `13-01-DEFERRED-SUMMARY.md` (what was built, how it was
verified, what it found, what is put to the owner), `13-01-DEFERRED-RED.log`
(every red with its provenance), `13-01-DEFERRED-DIFF.patch` (their kernel
half as one diff), and `deferred-items.md` (each item with its dated line,
the correction, and what is left for a word).
