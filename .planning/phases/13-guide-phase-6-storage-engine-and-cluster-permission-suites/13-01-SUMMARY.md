# Plan 13-01 — virtio-blk and `#S`: summary

**Status (2026-12-07).**  Built and verified on the branch `plan-13-01-virtio-blk`
over `main` at `d5ebd72`: nine commits, `4196c15` to `89f5e8c`, their kernel half shown
as one diff (`13-01-DIFF.patch`).  **Landed on `main` the same day at the
owner's word ("let's get everything into main and then push")** as `477c1e3` to `2a9d4eb` —
the branch onto the records before it, each commit its branch commit's
patch by patch-id — and verified again from a clean worktree at the landed
tip ("The landing").  STOR-14 is ticked.  Not pushed at the writing;
pushed right after the landing's records were committed.

## The owner's word, and what it ordered

"I'd like to push main and then since were going to work on std::od::fd,
then we might want to implement virtio-blk first, so we can actually
persist to block storage via qemu/kvm attached storage." (2026-12-07.)
`main` was pushed as it stood first; the plan was approved through its
two defaults (`13-CONTEXT.md`, D-01 to D-05): both device ids through
the modern interface, and a scope of the driver, `#S` and the
persistence gate.  The word's approval — "I approve the kernel diff,
make sure you push after landing it" — was plan 09-18's, landed and
pushed that day; this plan's kernel half waited for a word of its own and
was shown as one diff.  The word came at the landing: "let's get everything into main and then push."

## What was built

**The transport (`port/src/virtio.rs`, still `#![forbid(unsafe_code)]`).**
`negotiate_with(cfg, want)` is the one §3.1.1 machine with a caller's
mask — the NIC's `negotiate` is a call to it with the net mask, and the
bytes it writes did not move (pinned register for register).  Beside
the untouched net `Ring`, `BlkQueue<M: RingMem>`: one request slot as a
three-descriptor chain (the 16-byte header, one data descriptor of 1..8
whole sectors, the status byte), published in §2.7.13's order and
retired in §2.7.14's — a used entry must name the chain's head and
carry the status byte alone or, for an IN, the data and it; the status
byte is seeded 0xFFFF, so a completion the device wrote nothing into
cannot read as OK.  No indirect descriptors, no EVENT_IDX, no BLK_SIZE,
no DISCARD (`4196c15`).

**`#S` (`port/src/devsd.rs`, `#![forbid(unsafe_code)]`).**  Harvey's
`devsd.c` as it behaves, each rule cited to its line: `sdctl` 0644 and
reading empty; `sdF<n>/` with `ctl` 0644, `data` 0640 and the named
partitions, lengths in bytes; the qid's four fields; `part` and
`delpart`; the `ctl` text; `sdbio`'s arithmetic — a call clipped at
2 MiB and at the partition's last sector, a read past the end 0, a
write there "i/o error", an unaligned write a read-modify-write that
never crosses the last sector, the donor's two quirks kept and pinned.
No `raw` file: virtio-blk takes no SCSI commands.  `sdctl` and a unit's
`ctl` open for writing to the host owner alone; the other mode bits are
reported, as every local r9 device reports them.  Up to four units
(`4196c15`, `d6201dc`).

**The wait.**  One transfer at a time a unit — a per-unit owner and
waiter list — with the done flag and the waiter's registration under
one lock, so a completion between the probe and the sleep is never
lost.  A new lock rank, `LockRank::BlkIrq` (91), above `NetIrq`.  A
FLUSH closes every write on a unit whose device negotiated FLUSH and
not CONFIG_WCE (`4196c15`, `d6201dc`).

**x86_64 (`x86_64/src/platform/q35/pci.rs`, `q35/mod.rs`, `main.rs`,
`trap.rs`, `syscall.rs`; `sd` in `config_q35churnshell.toml`).**  The
walk takes both ids into four discovery slots; the bind is a disk at a
time — the BAR the firmware assigned, kept, sized and read back (or
moved by the `blkbar=` boot token, with the memory decode off across
the move); the capabilities' extents held to the BAR; the features
negotiated and printed; the cache policy; five pages; the notify's
reach; the ops `#S` publishes.  One IDT vector (0x22) for every disk
(`164d827`, `e107e2d`).

**aarch64 (`aarch64/src/platform/virt/pci.rs`, `main.rs`, `trap.rs`,
`syscall.rs`; `sd` in `config_virtshell.toml`).**  The walk goes on
past the NIC; each disk's BAR4 is assigned in the DTB's 64-bit MMIO
window a 64 KiB stride past the NIC's, the decode off across the move;
one INTID a disk (the DTB's route), the unit found from it (`89f5e8c`).

**The gates.**  `sdtest`, a raw program, and `boot-r9-sd-x64`: two
QEMU spawns over one pair of 64 MiB images, the first writes and QEMU
is killed outright, the second writes nothing; the host builds a model
of each disk and runs `cmp`, after each boot and against the same two
expected files (`176a1dc`, `eed6ed8`).  `boot-r9-sd-high-frames-x64`: the
same in an 8 GiB guest with the disks' BARs and DMA pages above 4 GiB
(`ce5ff0e`).  `boot-r9-sd`, the aarch64 gate: no std is built for
aarch64 before plan 09-14, so its legs are Plan 9's own tools typed at
rc's prompt — `ls`, `bind`, `cat`, `echo`, `dd`, `hmd5sum` — each
command one stage, its whole output; and it runs the bind itself,
`bind -a '#S' /dev` (`dd8e9e6`).  A CI job for each of the three.

## The nine commits, oldest first (`d5ebd72..89f5e8c`)

The hashes are the branch's before the landing; "The landing" below gives
those on `main`.

- `4196c15` — feat(port): virtio-blk's transport and `#S` — the device tree, sdbio's arithmetic and the wait, host-tested over a RAM disk (plan 13-01, step 1)
- `176a1dc` — test(std,gates): sdtest — the storage gate: `#S` over one pair of disks twice, QEMU killed outright after each boot (plan 13-01, step 3)
- `eed6ed8` — test(std,gates): sdtest and its driver reconciled with the program's real lines and the donor's ctl rule (plan 13-01, step 3)
- `d6201dc` — fix(port): `#S`'s publication takes no trip to the heap under its transfer lock (D-26), and a test binary that sees one
- `164d827` — feat(x86_64): virtio-blk's disks — the walk, the bind, the driver ops and the IRQ line (plan 13-01, step 2)
- `e107e2d` — feat(x86_64): the disks' BAR boot token `blkbar=`, the bind's count of what lies above the 4 GiB alias, and a BAR's move with the decode off (plan 13-01, step 3b)
- `ce5ff0e` — test(gates): the high-frames storage gate `boot-r9-sd-high-frames-x64`, and CI jobs for both storage gates (plan 13-01, step 3b)
- `dd8e9e6` — test(gates): the aarch64 storage gate `boot-r9-sd`, its legs typed at rc's prompt, the gate apps' own diffutils, and a CI job (plan 13-01, step 4)
- `89f5e8c` — feat(aarch64): the disks' bind — the walk goes on past the NIC, a BAR and an interrupt a disk, `#S` published (plan 13-01, step 4)

Each names no hash but one: `eed6ed8` names `176a1dc`, an earlier commit of
the same branch, by its hash on it.

## The landing (2026-12-07)

The owner's word: "let's get everything into main and then push".  `main` stood this plan's records
alone over `origin/main` (unpublished), so the branch went onto that tip and
`main` fast-forwarded to it.  The hashes before the landing and on `main`:

| before | on `main` | the commit |
|---|---|---|
| `4196c15` | `477c1e3` | feat(port): virtio-blk's transport and `#S` — the device tree, sdbio's arithmetic and the wait, host-tested over a RAM disk (plan 13-01, step 1) |
| `176a1dc` | `7685bbd` | test(std,gates): sdtest — the storage gate: `#S` over one pair of disks twice, QEMU killed outright after each boot (plan 13-01, step 3) |
| `eed6ed8` | `69086e4` | test(std,gates): sdtest and its driver reconciled with the program's real lines and the donor's ctl rule (plan 13-01, step 3) |
| `d6201dc` | `6e90cc4` | fix(port): `#S`'s publication takes no trip to the heap under its transfer lock (D-26), and a test binary that sees one |
| `164d827` | `080dfc2` | feat(x86_64): virtio-blk's disks — the walk, the bind, the driver ops and the IRQ line (plan 13-01, step 2) |
| `e107e2d` | `e1e83e7` | feat(x86_64): the disks' BAR boot token `blkbar=`, the bind's count of what lies above the 4 GiB alias, and a BAR's move with the decode off (plan 13-01, step 3b) |
| `ce5ff0e` | `0ee5bf1` | test(gates): the high-frames storage gate `boot-r9-sd-high-frames-x64`, and CI jobs for both storage gates (plan 13-01, step 3b) |
| `dd8e9e6` | `3d1c203` | test(gates): the aarch64 storage gate `boot-r9-sd`, its legs typed at rc's prompt, the gate apps' own diffutils, and a CI job (plan 13-01, step 4) |
| `89f5e8c` | `2a9d4eb` | feat(aarch64): the disks' bind — the walk goes on past the NIC, a BAR and an interrupt a disk, `#S` published (plan 13-01, step 4) |

Each is its before-commit's patch by patch-id (9 of 9), with its tree, author
and committer the re-based commit's; one message changed in its pin alone —
the third's, naming the second by its landed hash.  The records above and the
red log name the pre-landing hashes by design: they are the commits the runs
were taken at.  `13-01-DIFF.patch` is the same diff on either.

The landing's pass, from a clean worktree at `2a9d4eb` (`e-quick/land/verify-all.sh`):

- Every commit of `b287ff0..2a9d4eb` checked and built four ways: 9 of 9 green, the
  builds' warning counts 26, 41, 38, 45 on each.
- The host suite 1,753 passed, 0 failed, 4 ignored; aarch64's host tests 124 and 147 passed on the two cfg legs.
- Clippy's warning multiset: the base's plus one on each of the four legs
  (100 → 101, 116 → 117, 124 → 125, 136 → 137 warnings by message and path).
- Both boot tests green (2 s, 15 s).
- CI's quick gate command green under KVM (178 s) and TCG (185 s).
- The std gate's 259 stages green under KVM (176 s) and TCG (227 s).
- The flake's gates, one after another: 16 green — the three storage gates
  among them (46 s, 48 s and 100 s, the last aarch64's under TCG).

## The landing pass (before the landing, at `89f5e8c`)

From a clean worktree at `89f5e8c`, `e-quick/land/verify-all.sh`
(2026-12-07):

- Every commit of `d5ebd72..89f5e8c` checked (`cargo xtask check`) and
  built four ways (x86_64 default and q35cpu, aarch64 virtshell and
  virt): 9 of 9 green — checked, then built; the four builds' warning counts 26, 41, 38, 45 on every commit.
- 1,753 passed, 0 failed, 4 ignored
- 124 passed and 0 failed on the default leg, 147 and 0 on the virtshell leg
- Clippy on the four kernel legs against the base worktree's, as
  multisets of (message, path): the base's plus one on each of the four legs — `duplicated attribute @ port/src/devsd.rs`, the new module's `forbid(unsafe_code)` pair (100 → 101, 116 → 117, 124 → 125, 136 → 137 warnings by message and path)
- rustfmt: the change adds no hunk of its own; the one hunk beyond the
  base's in `aarch64/src/platform/virt/pci.rs` is its import block's
  order, the base's own drift restated under wider cfgs.
- Both boot tests green: x86_64's q35cpu profile (18 s) and aarch64's virtpanic profile (17 s), each with `-smp 2`
- CI's quick gate command green under KVM (178 s) and TCG (186 s), `GATE-PASS rio-serving` and `GATE-PASS control-no-rio` in each
- The std gate green under KVM (210 s; 259 stages ok, wc's legs 20) and TCG (271 s; 259 stages ok, wc's legs 20)
- The flake's gates, one after another: 16 green —
  the three storage gates among them, at
  52 s, 51 s and 118 s.

Before the pass, on the same text, in the dev worktree: the four builds
with the port half's warning counts (26, 41, 38, 45; the x86_64 gate
profile's 64); the three storage gates with a PATH holding nothing but
`nix` (74 s, 39 s and 56 s), each wrapper's PATH holding `diffutils-3.12`
from the store.

## Reds, each shown before its green (`13-01-RED.log`)

1. **The gate at the port half's kernel** (`176a1dc`, red by design):
   `#S` attaches and binds no disk — `sdtest: FAIL open #S/sdF0/ctl:
   namec: does not exist`.
2. **D-26** (`d6201dc`): the first kernel that bound a disk panicked at
   `#S`'s publication — `smp: LOCK RANK VIOLATION on cpu 0: holds
   "devsd_xfer" (rank 91); requested "heap_alloc" (rank 80)`.
3. **The BAR move under KVM** (the fix, `e107e2d`): a disk's BAR written low
   half first answers between the two writes at the old high half over
   the new low one; in the 8 GiB q35 guest, the disks moved to
   `blkbar=0x300000000`, that parked disk 0 on the NIC's BAR
   (`0x7000000000`) and qemu left — `kvm_mem_ioeventfd_add: error adding
   ioeventfd: File exists (17)`.  Checked by a prediction before the fix;
   TCG has no ioeventfds, so CI cannot show it.
4. **aarch64** (`dd8e9e6`, red by design): at the kernel without the
   aarch64 disks the gate stops at `evidence found-transitional`, the
   walk printing the NIC alone.

Mutation reds, each applied, built and caught: the transport's and the
device's on the host (`4196c15`: the data descriptor's write flag, the end
clip, the read-modify-write's read and its mend); D-26's two shapes and
the capacity pin (`d6201dc`); x86_64's token (`e107e2d`, four); aarch64's
twelve (`89f5e8c`: the ids, the cache policy, the extents, the BAR's
address, stride, window and alignment, the interrupt's unit, the
trigger's name, the notify's reach).

## What a transfer costs (recorded, not optimized)

On x86_64, by `sdtest`'s own clock in the gate: a read request is 37–65
µs under KVM and 0.48–0.66 ms under TCG, the same in the 8 GiB guest
with its frames above 4 GiB.  A write is one host flush: 0.83 ms a
request when the host's own `fdatasync` was a 634 µs median, and
2.6–4.3 ms when it was 2.7–3.8 ms — the write follows the host's
storage, not the guest's size or where its frames lie.  On aarch64 no
per-request cost was taken (no `sdtest` there); the gate's own duration
under TCG is 56–118 s for its two boots.

## Kernel findings along the way

**Fixed in this plan.**
- **D-26 as a free** (`d6201dc`): a rank above 80 may not allocate OR
  free — `#S`'s publication freed a buffer under its transfer lock.
  The rank table's "never allocate" is read "allocate or free" now, and
  `port/tests/devsd_heap_rank.rs` sees a trip the unit tests cannot
  (their heap is unranked).
- **A test's wrong words about `delpart`** (`eed6ed8`): a `ctl` opened
  before a `delpart` still takes a verb — the unit's version is what
  the C compares.

**Observed or read, NOT fixed — for the owner.**  The owner's word at the
landing, on four of them: "We do want to address these at some point, perhaps after factotum lands" —
the union directory's listing, errstr(2)'s write half, `#c/sysname` and
namec's walk refusals; each with its mechanism and the donor's own
behaviour in `deferred-items.md` beside this file; the fourth's fix — namec's
error words, in three parts — the owner approved in shape at the same word,
for the same time (`13-CONTEXT.md`, D-06).  The rest wait for a word.
- **The NIC's own BAR moves keep the low-half-first order** (x86_64
  `q35/pci.rs` `bind_inner` under `nicbar=`, aarch64 `virt/pci.rs`'s
  NIC bind): the mirror image of red 3 — a NIC moved onto a disk's BAR.
  Not observed: on the gates' machines the NIC's BAR is the window's
  base and the middle address is its own.
- **A directory something was bound onto LISTS its head alone**
  (observed on aarch64: after `bind -a '#S' /dev`, `ls -l /dev` shows
  `#c`'s files and no disk), while a lookup does fall through the
  chain.  `port/src` has no union directory read.
- **errstr(2)'s write half is missing:** `ERRSTR(41)` copies out alone,
  so a user's `werrstr()` sets nothing and a later `%r` prints whatever
  error the process last met (observed: dd's line after a short write
  carried `namec: does not exist`, three processes stale).
- **`#c` has no `sysname`:** `init: can't open #c/sysname: namec: does
  not exist` on every boot of either arch's gate.
- **namec turns every walk refusal into "does not exist"** (`eed6ed8`):
  a device's own words for a refusal never reach a caller of `open`.
- **The cache policy and the id check are written once per arch**, as
  the NIC's extent check was before `cap_extents_hold` took it.
- **`BlkQueue::reap`'s barrier rests on its caller** (read, not
  observed): it fences once, BEFORE the used-index read — the "status
  read, barrier, read the buffer" idiom — so that a weakly ordered CPU
  cannot read a stale index after seeing the interrupt and sleep
  through it; the one fence orders the entry and the data after that
  read too.  Linux's split ring and r9's net `next_used` put their
  barrier the other way, after the index read and before the entry
  reads ("only get used array elements after they have been exposed by
  host"), and the specification asks none for the used ring's reads
  (virtio 1.1, 2.6.13.4.1 asks one only before the driver's own
  suppression check).  Neither order is wrong; `reap`'s needs the ISR
  read to stand before it.  Both of its callers read the ISR byte
  first, as its contract says, and the host tests pin the fence's
  position; a `reap` called from a poller would stand on nothing — none
  exists.  Not changed.
- **The FLUSH-after-write path is host-pinned only:** QEMU offers
  CONFIG_WCE, so no gate's disk takes the other branch.

**Fixed beside the plan's own work.**  `cmp` was an undeclared
dependency of the storage gates — the host's here, the runner's in CI
(`dd8e9e6` puts `diffutils` in the gate apps' own supply).

**Fixed since (2026-12-08).**  The four — and two kernel findings of plan 09-19,
by the owner's decision ("the unmount findings do join the fix list") — are six
commits on `plan-13-deferred-fixes` over `main` at `2e47428`,
`0711c42` to `c6c1c66`: `13-01-DEFERRED-SUMMARY.md`,
`13-01-DEFERRED-RED.log`, `13-01-DEFERRED-DIFF.patch`; `deferred-items.md`
carries a dated line on each, one correction to the fourth's text, and what
the fixing found.

## Not in this plan

Swap's disk tier (MEM-22's fd attach), a filesystem, DISCARD, a queue
depth, MSI-X, a `raw` file, mode bits enforced, and the bind-at-`/dev`
leg on x86_64 (D-29: `bind(1)` is not a member of the chain image; it
returns with plan 09-19's raw bind).

## Where things are

The phase directory: `13-CONTEXT.md`, this file, `13-01-PLAN.md`,
`13-01-RED.log`, `13-01-DIFF.patch` (the kernel half:
`git diff `d5ebd72` `89f5e8c` -- port x86_64 aarch64`).  The gates:
`gates/x86_64/sd-r9.expect`, `gates/aarch64/sd-r9.expect`,
`nix/gates/sd-r9-x64.sh`, `nix/gates/sd-r9.sh`; the program:
`sys/src/libstd_r9/examples/sdtest/`.
