# Scale audit — owner targets of 2026-11-27

Audit only: no code changed. "measured" means run on the KVM host against the
branch tip's kernel (`481a330`); "read" means taken from the source;
"computed" means arithmetic on values read from the source.

## Targets (owner, 2026-11-27)

- **RAM:** more than 100 GiB.
- **Storage:** hundreds of terabytes.
- **File paths:** expected to exceed 2048 characters.

> "Let's make sure we are planning things accordingly at this fundamental
> level."

## Summary

1. None of the three targets is stated in the plans. ROADMAP, REQUIREMENTS,
   PROJECT, the intel notes and the architecture and protocol documents carry
   no memory-size, direct-map, name-length or path-length statement, and the
   verification plan configures its VMs with 2 GiB
   (`r9-permissions-and-test-plan.md:88,118,139`).
2. The x86_64 kernel cannot use more than about 4 GiB of RAM today, and it
   fails silently: 2 GiB and 4 GiB boot to the prompt; 8 GiB hangs before its
   first line of output (measured).
3. The kernel rejects every path argument longer than 127 bytes (read).
4. No storage stack exists yet; its wire already carries 64-bit offsets, and
   the engine's own records are where the width has to be kept (read;
   corrected 2026-11-28, section 9).

## 1. Memory

| # | Finding | Source | How |
|---|---|---|---|
| M1 | RAM is reachable only through one 1 GiB page. Every physical access the kernel makes (`phys_ptr_mut`) asserts `pa < 1 GiB`. | `x86_64/src/l.S:613-616`, `x86_64/src/proc.rs:136`, `:455` | read |
| M2 | 8 GiB: panics `PA … outside the KZERO window` before the console exists and spins in the panic handler forever. 2 GiB and 4 GiB: boot to the prompt. Cause: the allocator pre-zeroes 15% of all frames and zeroes them through that window — 0.6 GiB at 4 GiB, 1.2 GiB at 8 GiB. | `proc.rs:455`, `port/src/palloc.rs:51,362`, `x86_64/src/pagealloc.rs:229-232` | measured |
| M3 | The alias cannot simply be enlarged where it is: `KZERO` sits 2 GiB below the top of the 64-bit space. | `l.S:32` | computed |
| M4 | 127 TiB of unused kernel virtual space in PML4 slots 256..509 (only slot 400 is taken, by the per-process kernel-stack window). | `proc.rs:184` | computed |
| M5 | One 4-byte pin count per frame of the machine's whole address span, allocated at boot from the kernel heap: 100 MiB at 100 GiB of RAM, 1 GiB at 1 TiB. | `port/src/palloc.rs:263,347-349` | read |
| M6 | The kernel heap is a fixed 32 MiB `.bss` arena and exhaustion panics. M5 alone exhausts it at a 32 GiB address span. | `port/src/globalalloc.rs:153`, `x86_64/src/runtime.rs:27` | read |
| M7 | Pool targets are percentages of RAM: 15% of frames kept pre-zeroed and 5% low water — 15 GiB held and zeroed at boot on a 100 GiB machine. | `palloc.rs:51,362-363` | read |
| M8 | Device memory at or above 4 GiB panics, all PCI and virtio MMIO goes through that path, and firmware-assigned BAR addresses are kept as assigned. | `proc.rs:121-127`, `x86_64/src/platform/q35/pci.rs:227-689,828-839` | read |
| M9 | The whole firmware memory map is capped at 32 entries. | `x86_64/src/platform/q35/mb2.rs:181,220,252` | read |
| M10 | Static caps: process table 512 (2048 under the churn profile), never reaped; 32 descriptors per process; 64 CPUs; 64 MiB boot-module stash in `.bss`; image page cache of 1024 blocks, sized "for the boot image" (closed 2026-11-28: a table that grows, on frames — section 7). | `proc.rs:151-163`, `port/src/smp.rs:57`, `l.S:85`, `pagealloc.rs:32-35` | read |
| M11 | Frame numbers are `u32`: fine to 16 TiB, a ceiling to record. | `palloc.rs:68,79` | read |
| M12 | No IOMMU; DMA uses physical addresses directly. Whether every DMA path is 64-bit was not checked. | | unverified |
| M13 | Boot today is BIOS + GRUB. Large machines boot via UEFI; GRUB provides multiboot2 there too. Not tested. | | unverified |

Reproduce M2 (the ISO is the composed chain ISO; `-smp 1` keeps the kernel-stack
wedge out of the picture):

```
qemu-system-x86_64 -M q35 -cpu host -smp 1 -m 8192M -accel kvm -cdrom boot.iso \
    -nographic -no-reboot        # nothing after GRUB's "Booting `r9'"
qemu-system-x86_64 ... -m 4096M  # reaches the "% " prompt
```

## 2. Storage

| # | Finding | Source | How |
|---|---|---|---|
| S1 | No block device driver exists (no NVMe, AHCI or virtio-blk); the storage engine is unplanned work (ROADMAP Phase 13). | | read |
| S2 | The 9P2000.aead wire carries file offsets and cursors as `u64` and Qid paths as `u64`; `iounit` is `u32`; bodies are 4 KiB pages. | `rfc-9p2000-aead.md:277-280,14` | read |
| S3 | The executed-image page cache is keyed by `(image_id, page_idx)` with a 32-bit page index taken from the page's *virtual address* (`text_page_key`: `va >> 12`): it bounds a program's virtual size at 16 TiB, and is not the path a disk-backed file's pages take (the storage engine's cache does not exist yet). Corrected 2026-11-28: this row first named the 32-bit index as a storage bound; it is none. | `port/src/pagecache.rs:55-57`, `x86_64/src/proc.rs:298-299` | read |
| S4 | The boot RAM-disk filesystem uses `u32` block offsets. Boot-only; not the path a disk-backed root takes. | `port/src/paqfs.rs:69,170` | read |

## 3. Paths

| # | Finding | Source | How |
|---|---|---|---|
| P1 | Every path or name argument is copied from user memory with a 128-byte bound and a longer one fails with "string too long" — 13 call sites across exec, open, create, stat, wstat, remove, bind, mount, unmount and chdir. | `x86_64/src/syscall.rs:313,633,675,679,714,752,759,869,873,937,1046,1137,1539`; `ERRMAX` at `proc.rs:141`; `x86_64/src/usermem.rs:331` | read |
| P2 | exec accepts at most 32 arguments, each at most 128 bytes, and a path at most 128. | `syscall.rs:311-313` | read |
| P3 | The process name is a 28-byte field, silently cut to 27 bytes: `ps` and `#p` show truncated names for long elements. | `proc.rs:1312,1549` | read |
| P4 | Kernel device servers bound element names individually; one found: environment names. Each server needs checking. | `port/src/devenv.rs:180` | read |
| P5 | The protocol documents state no element-name maximum. Standard 9P strings are length-counted; the server-side limit becomes a Fossil/Venti design decision. | `rfc-9p2000-aead.md:309` | read |

## 4. What already fits

- Physical addresses are `u64` (`port::mem::PhysAddr`).
- File offsets and cursors on the wire are `u64` (S2).
- The user address space is 128 TiB (`x86_64/src/exec.rs:647`).
- Path resolution holds no whole-path buffer and sends one element per Twalk,
  so a long path is never limited by the 16-element walk bound
  (`port/src/namec.rs:186-262`, `port/src/devmnt.rs:856-872`,
  `port/src/chan/msg.rs:29`).

## 5. Planning items proposed (owner decisions)

1. **Record the targets as requirements**, each with a number and a
   verification leg, so later phases plan against them instead of the gate
   guest's 1 GiB.
2. **Kernel memory model (x86_64).** A direct map of all RAM, built at boot
   from the firmware memory map into free PML4 slots (M3, M4), covering RAM
   ranges only; keep the kernel image mapped where it is linked; retire the
   1 GiB assert (M1, M2). Device memory through a mapping facility instead of
   the fixed 4 GiB alias (M8).
3. **Frame metadata and heap.** No per-frame arrays from a fixed heap: sparse
   pin counts, or metadata carved from RAM at boot (M5, M6). A kernel heap
   that grows from the frame allocator. Pool targets as absolute bounds, not
   percentages (M7).
4. **Caps.** Decide which of M9 and M10 become dynamic or are raised: memory
   map entries, process table and descriptor tables, CPU count, module stash,
   page-cache sizing.
5. **Paths.** A named path bound chosen for the target (a single constant, set
   well above 2048, or unbounded up to a memory limit) in place of `ERRMAX`
   (P1); exec limited by total size rather than 32 × 128 (P2); a
   variable-length process name (P3); every kernel device server's element
   bound checked (P4); an element-name maximum and length-counted names
   required in the storage design (P5).
6. **Storage.** 64-bit block addresses, offsets and sizes end to end;
   the engine's cache and index keyed 64 bits wide (the executed-image
   page cache's 32-bit index (S3) is not on a stored file's path —
   corrected 2026-11-28, section 9); the engine's structures sized for the
   machine rather than the boot image.  Recorded 2026-11-28 as `SCALE-03`
   and `STOR-08` to `STOR-13`, requirements of ROADMAP Phase 13.
7. **Verification.** A large-memory boot leg (cheap: QEMU only backs guest
   memory the guest writes — today's 32 GiB run cost nothing) and long-path
   and large-file cases in the test harness, whose VMs are 2 GiB today.

## 6. Effect on the pending kernel-stack decision

The first-GiB alias is not a foundation to build on: it is the limit that
stops the kernel at 4 GiB today. The `-smp 2` fix should not wait for the
memory-model work, but it should be built so that work does not undo it:

- either a kernel-stack arena reserved at boot in low memory next to the
  kernel image, reached through whatever direct map exists — only the
  physical-to-virtual translation moves when item 2 lands, since the kernel
  image's own mapping stays where it is linked;
- or the shared virtual window with per-process entries, which does not depend
  on the direct map at all.

Recommendation unchanged in kind: the arena, as the smaller change; and item
2 opened as planning work in its own right.

## 7. Status (2026-11-28)

Done on branch `feat/x86_64-memory-model` (stacked on the two-CPU fix and the
sleep fix; local, nothing pushed):

- **Item 2, the direct map (M1, M2, M3, M4).** `x86_64/src/directmap.rs` maps
  the RAM above the first gibibyte at `0xffff_8000_0000_0000 + pa`, into the
  PML4 slots 256..=509 the boot tables leave free (127 TiB of virtual space,
  physical addresses to 128 TiB), at boot from the firmware map before the
  frame allocator is seeded: 1 GiB pages for aligned gibibytes, 2 MiB pages at
  range edges, and the sub-2 MiB edges withheld from the pools. Its table
  pages (two on every shape measured) come from a low-RAM reservation beside
  the kernel-stack arena. `phys_ptr_mut` reaches the first gibibyte through
  KZERO as before and the rest through the map; every process PML4 copies the
  kernel half from the boot table (slots 256..=511). The kernel image and the
  stacks keep their addresses, so a 1 GiB guest builds no map and runs as
  before.
- **Item 3, frame metadata and pool bounds (M5, M7).** `port/src/palloc.rs`
  keeps the managed set and a pin count only for frames that have one (a map,
  not a table sized by the machine). The clean target and the low-water mark
  are capped at 64 MiB and 16 MiB; the percentages hold below that.
- **Item 4, two caps raised.** The firmware memory map keeps 128 entries (was
  32) and the boot-information stash is 32 KiB (was 4 KiB).
- **Found on the way, M14: the demand pager's mapping log.** Every mapped page
  had a 32-byte record in a `Vec` on the 32 MiB kernel heap, and every page
  fault asked "is this page mapped?" by scanning it. A process mapping 1 GiB
  needed an 8 MiB heap vector, then a 16 MiB one, where the heap ran out
  (`oom: Layout { size: 16777216 }`), after a quarter of a million linear
  scans. It was first made a radix tree keyed by address (four levels of
  512-entry nodes, each one page from the frame allocator), and on
  2026-11-28, at the owner's direction, a growing Flattened TPHT on frames
  (`x86_64/src/maplog.rs`, on `ds/src/tpht`): 16 home blocks without overflow
  banks to start (two frames), banks and doubling at 85% from 256 blocks,
  one old block moved at a time when the table doubles. Nothing that grows
  with what a process maps comes from the heap; the one heap object is a
  table's descriptor (about 350 bytes, one or two per process). Measured on
  the host, a record being one 4 KiB page: a process with 65,536 pages
  scattered over the user half holds 3.2 MiB of table where the tree held
  458 MiB, and a process mapping 1 GiB contiguous holds 12.8 MiB where the
  tree held 2 MiB. aarch64's log took the same table the same day (next
  bullet).
- **Found on the way, M15: a console line per fault.** Every demand page-in
  printed a line (a console lock and thirty-odd UART bytes a page). The lines
  are now behind the `faulttrace` boot token.
- **M8 on this venue.** QEMU keeps the whole PCI hole below 4 GiB at every RAM
  size measured from 8 GiB to 128 GiB (2 GiB of RAM below the boundary, the
  rest above), and the NIC driver already moves a firmware BAR assigned above
  4 GiB into the low window. Device memory at or above 4 GiB stays unsupported
  on a host whose firmware places BARs high: recorded, not built, since it
  cannot be exercised here.
- **M10's page-cache cap, and aarch64's log; closed 2026-11-28 (the owner's
  decision after asking why the heap-backed store was the default).** The
  executed-image cache's table was 1,024 TPHT home blocks on the 32 MiB kernel
  heap: about 19,000 pages however much RAM the machine had, then `Full`. It is
  now the growing Flattened TPHT the mapping logs use, on frames
  (`port/src/pagecache.rs` over `port/src/framestore.rs`: 64 blocks to start,
  banks and doubling at 85% from 256), so boot takes nothing for it and it is
  as large as what it caches. The store and the two-CPU log moved into `port`
  (`framestore.rs`, `proclog.rs`): one implementation, and each architecture
  gives it three things in its `maplog.rs` — the frames, the process table's
  lock and the record. On x86_64 a frame is reached through the direct map;
  aarch64 has no permanent mapping of RAM, so each frame's `KZERO + pa` alias
  is mapped in the kernel table when it is taken and torn down when the frame
  goes back (the owner's requirement: back in the allocator the page may be
  anyone's); one frame proves both halves at boot (`maplog::selftest`). The
  cache holds `PAGE_CACHE`
  for every operation, so it needs none of the log's reader tickets: the next
  table is built before the lock and swapped inside it, and a replaced table's
  frames go back after it. aarch64's mapping log, a heap `Vec` that every
  fault scanned ("is this page mapped?"), is on the same table: found by
  address, two frames for a small process. No TPHT store is a default any
  more, and lint-contract rule R7 keeps the heap-backed one out of every
  kernel crate's production code. Running the aarch64 memory-pressure gate
  many times over then found three defects older than this work, which the
  new tables' frames had brought within the gate's reach (STATE.md, the
  frame-backed TPHT bullet); they are fixed, each as its own commit.
  - *Measured on the host* (`pagecache::tests::measure_the_table_s_doublings`,
    run on demand on one P-core; ±30% run to run). 300,000 pages take 32,768
    blocks and 3,285 frames: 44 bytes a page at 57% occupancy (31 at 85%, up
    to twice that between doublings). An insert of a fresh page costs
    0.22–0.47 µs (it was 0.37–0.61 before the first-table check was folded
    into the insert's own critical section) and a lookup 0.18–0.27 µs, the
    same at 19,000 pages. The slow insert of each phase is the next table's
    build: 0.5 ms at 2,048 blocks, 4.4 ms at 8,192, 33 ms at 32,768, where
    every host page is faulted in and zeroed. The kernel takes its frames
    pre-zeroed from the pool; that cost is not measured in the kernel.
  - *Not done here.* The kernel heap is still one fixed arena (above); a
    store carved from RAM at boot was set aside for metadata that really is
    per frame (the pin counts, M5). On aarch64 a table frame's `KZERO + pa`
    alias is torn down with the frame, but a page-table frame that alias
    needed is not reclaimed (an emptied last-level table stays). And a
    process's log now takes frames — two for a small process, both tables
    while it doubles — where its `Vec` took heap: on a 100 GiB machine that
    is nothing, and on the gate's 8 MiB pool it is pressure the gate did
    not exert before.

Measured on the KVM host (a 100 GiB anonymous guest is refused by the host's
overcommit heuristic; a sparse file-backed one is not):

| Guest | Frames managed | Map: spans, bytes, table pages | First output | Leg |
|---|---|---|---|---|
| 8 GiB | 2,060,286 | 2, 0x1bfe00000, 2 | 0.63 s | pass, 15.6 s |
| 32 GiB | 8,351,742 | 2, 0x7bfe00000, 2 | 1.14 s | pass, 15.6 s |
| 100 GiB | 26,177,534 | 2, 0x18bfe00000, 2 | 1.62 s | pass, 19.1 s |
| 128 GiB | 33,517,566 | 2, 0x1fbfe00000, 2 | 2.15 s | pass, 19.1 s |

The leg: a tier image whose sweep is replaced by one process that doubles a
string to 1 GiB and compares its halves. About 2 GiB of heap is mapped, frames
above 1 GiB and above 4 GiB are handed out (the kernel prints the first of
each), and the bytes read back intact (`MEM-OK 1073741824`). The kernel heap
stays under 3 MiB of its 32. Before this work an 8 GiB guest panicked before
its first line of output.

Limits that are not the kernel's, recorded for the owner:

- The user library's malloc caps one process's heap at (3840 − 1) MiB and one
  allocation below 2 GiB (`sys/src/libc/port/malloc.c`, `pool.c`).
- exec takes at most 32 arguments of 128 bytes, and the kernel caps each
  path-like argument at 128 bytes (`ERRMAX`). The leg's first workload, an awk
  program as one argument, failed on that. Item 5.
- `brk` maps every grown page eagerly rather than on fault.
- The frame number is `u32` (16 TiB, M11); the direct map covers 128 TiB.

Still open from section 5: the rest of item 3 (the kernel heap is still one
fixed 32 MiB arena: nothing in it now grows with RAM, but it does not grow
either, and the QuickFit side table holds 4096 headers); the rest of item 4;
item 6; item 7's large-file cases.

A fixed cost recorded on 2026-11-28, after the CI work: a process's kernel
stack is 32 KiB with a 4 KiB guard page below it (the in-kernel 9P loopback's
crypto path runs deeper than 16 KiB; aarch64 took the same step in
`e5ae868`). The arena is one slot per process-table entry, withheld from the
pools like the kernel image: 16 MiB at the default 512 entries, 64 MiB in the
churn profile (2048). It does not grow with RAM, so the target machines do
not feel it; a small guest does (the mem-pressure gate's 256 MiB guest boots
with it).

## 8. Paths (2026-11-28)

Done on branch `feat/x86_64-paths` (stacked on the memory branch; local,
nothing pushed):

- **P1, the path bound.** `port::namec::PATHMAX` (16 KiB) replaces
  `ERRMAX` at every path or name argument the syscall layer copies from
  user memory: 13 call sites on x86_64 (exec's path, open, create, chdir,
  remove, stat, wstat's name form, bind's two, unmount's two, mount's two)
  and the same 13 on aarch64. `ERRMAX` stays what it is for error strings
  and note messages.
- **P2, exec's arguments.** Bounded by bytes, not by count: each string
  with its NUL and slot must fit the eager stack under the Tos
  (`EXEC_ARGS_BYTES`, 256 KiB less the Tos). The seed writes down through
  the eager stack pages instead of one page (was 32 arguments of 128
  bytes, all in the top page).
- **P3, the process name.** A variable-length field; it was cut at 27
  characters.
- **P4, device servers.** The environment device bounded element names at
  127 bytes (the donor's genbuf); it now uses `PATHMAX`. The others were
  checked: `devsrv` and `devip` bound numeric strings, `devssl` bounds a
  control line (128 bytes, a verb and its arguments, not a name), `devmnt`
  passes names through, and the 9P message layer counts walk names (16 per
  message) but bounds each only by the wire's 16-bit length.
- **P5** is left to the storage design: an element name is at most 64 KiB
  on the wire and the kernel accepts `PATHMAX`.

Measured, in the guest (a tier image whose sweep passes a 3000-character
path, as one element and as 1500 elements, and a 3000-character argument,
through `echo`, `ls`, `cd` and `bind`): before, each call failed with
`string too long`; after, each path resolves and answers `namec: does not
exist` (the boot filesystem is read-only, so nothing long exists to find)
and the argument comes back whole (`LONGARG 3000`). Host tests pin the copy
to `PATHMAX`, the exact fit of the initial stack, a seed that runs through
four pages with a 5000-byte first argument, and the name.

Limits that are not the kernel's, recorded for the owner:

- The userland shell builds a command name in a 1024-byte buffer and
  reports no reason when a name does not fit; a script cannot exec a
  longer path by name.
- aarch64's exec still takes 32 arguments of 128 bytes and seeds one page:
  its stack layout differs (one seed page, the Tos in the page below), so
  the multi-page seed was not mirrored. Its host tests and a cross build
  pass with the path bound.

## 9. Storage: what the target requires of Phase 13 (planning; nothing built)

The third target is hundreds of terabytes of storage.  There is no block
device driver and no storage engine yet (S1; ROADMAP Phase 13), so this is
what that phase has to carry, not a change made now.  Since 2026-11-28 it
is carried as requirements of Phase 13 itself: `SCALE-03`, met when
`STOR-08` to `STOR-13` are (`.planning/REQUIREMENTS.md`, Storage Engine;
`.planning/ROADMAP.md`, Phase 13).  Each requirement names the leg that
verifies it; this section is the evidence behind them.

Holds today, and must keep holding end to end:

- 64-bit block numbers, offsets and sizes wherever a file's bytes are
  named.  The wire carries offsets and cursors as `u64` and Qid paths as
  `u64` (S2), and `Chan.offset` is `u64`.
- `iounit` is `u32` (S2): a bound per message, not per file.

Does not hold, and belongs to the engine:

- **The storage engine's cache and index need 64-bit keys of their
  own.**  The page cache that exists (`port/src/pagecache.rs`) caches the
  pages of *executed images*, keyed by `(image_id, page_idx)` where the
  page index is the page's virtual address (`x86_64/src/proc.rs`,
  `text_page_key`): it bounds a program's virtual size at 16 TiB and is
  not on the path of a file's stored pages.  (An earlier version of this
  section named its 32-bit index as the first thing to widen; that was
  wrong, it is no bound on stored files.)  STOR-02 already keys the
  Venti index by the full 32-byte score, and its `arena_offset` is `u64`;
  the Fossil cache's key (score, or arena and block) is a Phase 13
  decision, and the wire's `u64` offsets are what bound file sizes until
  then (STOR-08).
- **The guide's tag record cannot name a full super-block.**  The
  implementation guide's `TagEntry` carries `compressed_size: u16` and
  `original_size: u16` (IG 7.2 in
  `r9-implementation-guide-amended-v3.md`; compendium 6.2 in
  `r9-architecture-and-code-v4.md`), which cap a block at 65535 bytes:
  one short of the 64 KiB data super-block the same section defines.
  Whether a block may fill a super-block or the engine's block size stays
  below it is a Phase 13 decision; either way the sizes must hold the
  engine's largest block, and block and arena numbers past 2^32 must
  survive the real encode and decode (STOR-08).
- **A store of hundreds of terabytes can be tested here without the
  hardware.**  The development host's filesystem (btrfs) accepts a sparse
  file truncated to 1 PiB and keeps no blocks on disk for it (measured
  2026-11-28: 16 TiB, 300 TiB, 256 TiB and 1 PiB, 0 blocks each).  A
  300 TiB sparse image as the guest's block device exercises block
  numbers past 2^32 at 64 KiB blocks (2^32 of them make 256 TiB) and
  offsets in the last terabyte; only the blocks a leg writes reach disk
  (STOR-09).
- **Sized for the machine, not the boot image.**  The executed-image
  cache was 1024 TPHT home blocks (`PAGE_CACHE_BLOCKS`,
  `x86_64/src/pagealloc.rs`), sized for the boot image's text pages: a cap
  of M10, closed on 2026-11-28 by a table that grows on frames (section 7),
  and until then a model of what the engine must not do.  The guide's
  16 MB index head array (IG 7.1) holds at most 16 million heads, against
  about 1.7 billion 64 KiB blocks in a 100 TiB store; and the engine's
  per-block structures (the mark-and-sweep `ArenaPresence` and
  `ReferencedBlocks` of STOR-06) are one per block of the store.  Their
  sizes follow the store and the machine by a stated rule with a stated
  floor, and they come from the frame allocator, not the fixed 32 MiB
  kernel heap (M6): the memory model's rule applied to the engine
  (STOR-10).
- **Element names on disk**: 9P strings and directory entries carry a
  `u16` length, and the kernel takes paths to `PATHMAX` (16 KiB, section
  8); the on-disk format must store a name at least that long (P5), and a
  directory must work with more entries than one block holds (STOR-11,
  STOR-12).
- The boot RAM-disk filesystem's `u32` fields (S4) are boot-only; a
  disk-backed root does not go through them.

What a large machine adds (from section 1), all STOR-13:

- **Device memory above 4 GiB (M8).**  On this QEMU venue the whole PCI
  hole stays below 4 GiB at every RAM size measured, so nothing exercised
  it and `kaddr` still panics there.  A real server's firmware may place
  NVMe BARs high, and the storage phase then needs a mapping facility for
  device memory; the direct map's table helpers (`x86_64/src/directmap.rs`)
  are the place to build it.  Whether a QEMU device can be given a BAR
  above 4 GiB, to test it, is not yet known.
- **64-bit DMA (M12)**: there is no IOMMU, and whether every DMA path is
  64-bit was not checked.  The target machine has RAM far above 4 GiB, so
  a driver that addresses 32 bits would fail there.
- **Booting from disk (M13)**: today's boot is BIOS + GRUB from an ISO;
  large machines boot via UEFI, untested.  A disk-backed root needs the
  boot path decided, and the decision recorded.
- The frame number is `u32` (M11): 16 TiB of RAM; not a storage bound, but
  the memory model's ceiling to keep in view on a machine that large.

The legs to plan with the engine are the requirements' own: host tests
through the on-disk encode and decode past 32 bits (STOR-08); a file past
4 GiB written across a 300 TiB sparse device and read back whole
(STOR-09); sizes named at mount and read at two machine sizes (STOR-10); a
path and an element name of 2100 characters created, found, renamed and
removed on a writable filesystem, which does not exist today (the boot
filesystem is read-only, which is why the paths leg of section 8 stops at
a lookup) (STOR-11); a directory of at least 10,000 entries (STOR-12); a
BAR above 4 GiB mapped and DMA through buffers above 4 GiB (STOR-13).
What this section may not do is grow a requirement: the numbers a leg
uses are in the requirements, and changing one is an owner decision
recorded there.

## 10. The four leftovers (2026-11-29)

After the large-memory legs landed the owner named what the summary still
carried: "The kernel heap is one fixed 32 MiB arena, and device memory at or
above 4 GiB is unsupported when firmware places it high. There is no IOMMU
check, and boot is BIOS only."  All four are built and verified, each as its
own commit on `main` (local; the push is the owner's word).  Nothing here
grows a requirement; the gates are named in `.planning/REQUIREMENTS.md`.

### The large-memory legs (SCALE-01's gate; `1c4dca0`, `fc6c9c3`)

`nix run .#boot-r9-large-memory-x64` boots the composed image for each size
in `R9_MEM_SIZES` (8G by default; the series is 8G 32G 100G 128G, in 123 s on
the KVM host) and proves what SCALE-01 asks: the whole RAM managed, the direct
map built, a process owning 1 GiB intact, frames above 1 GiB and 4 GiB handed
out, and the kernel heap's cursor the same across the sizes (within 8 MiB).
CI runs the 8G boot leg under TCG (`R9_LARGEMEM_LOAD=0`).  With the load,
the job failed twice on a GitHub runner (2026-11-29, on `5246d5a` and on
`7017245`), about 17 and 24 minutes into the leg.  The job's log was not
readable from the host that wrote this, and a guess from the timing — a
longer limit for the load's stage — changed nothing.  What the leg asks of
a host is known: about 3.7 GiB of memory at the load's end, and, where the
guest is backed by a sparse file, as much again written to the host's
disk; a GitHub runner's memory and disk are not known.  So the gate reads
its host now and backs each size's guest by a rule — memory when the
available memory holds the whole guest (2 GiB left for the host), a sparse
file when it does not but holds what the leg touches (4 GiB asked for the
load, 1 GiB for the boot) and so does the disk, and a refusal before any
boot, with the numbers, when neither holds (`R9_LARGEMEM_BACKING=auto`;
`mem` or `file` forces one).  On the KVM host the series is 8G on memory
and the rest on sparse files, in 73 s; the 1 GiB load is that host's.  The
x64 smoke and net-smoke drivers take `R9_MEM` and `R9_MEM_PATH` too.

Run across the sizes, the gate found what one size could not: the pools were
seeded a frame at a time, and the kernel heap's cursor followed the RAM —
2.5 MiB at 8G, 14.4 MiB at 128G, for as long as the kernel ran.  The free
stretches of the available range go in as runs now (`RoaringBitmap::insert_run`,
a run container bounded by a bitmap's size), and the cursor is 2.0 to 2.1 MiB
from 8G to 128G.

### M8 — device memory wherever the firmware places it (`b36d555`)

A BAR or an ECAM window above the alias is a device window now: mapped by the
direct map's tables at its linear address, `DIRECT_BASE + pa`, in 4 KiB pages,
the table pages from the frame allocator; `proc::kaddr` gives the alias below
the fourth gibibyte and the direct map above it, so one physical address has
one kernel address whatever it is.  The PCI bind keeps a firmware-assigned BAR
where it is and maps it; discovery does the same for an MCFG window above the
alias.  A window past the CPU's physical address width is refused by name.

Legs (`boot-r9-net-smoke-high-bar-x64`, and what the other legs met on their
own):

| Boot | Where the NIC's BAR was placed | Result |
|---|---|---|
| 1 GiB, SeaBIOS, `nicbar=0x180000000` | 6 GiB, by the boot token | all 48 stages, KVM and TCG |
| 1 GiB, SeaBIOS, `nicbar=0x7fc0000000` | 511 GiB, by the token | all 48, KVM (one run) |
| 8G, SeaBIOS, no token | 448 GiB, by the firmware | all 48, KVM |
| 1 GiB, OVMF, no token | 448 GiB (KVM), 768 GiB (TCG), by the firmware | all 48 |

Section 7's M8 bullet above said this venue keeps the whole hole below 4 GiB;
that held for the 1 GiB guest it measured, and not for a larger one: at 8G
SeaBIOS places the NIC's BAR at 448 GiB, and at 32G the old kernel's
"kernel-assigned" line shows it moving a firmware address down.  OVMF places
it high on the 1 GiB guest too.  The old kernel moved it down; this one maps
it.

### M12 — DMA and the IOMMU (`b18cbef`, `9fe4454`)

*Every DMA address is 64 bits.*  The NIC driver writes each queue's three
addresses as two 32-bit halves and each descriptor's address as a u64; every
buffer address is a u64.  What was 32 bits was the kernel's own reach: `kaddr`
panicked above the alias, so a ring page or a buffer taken from above 4 GiB
once the low frames were used would have stopped the kernel in its interrupt
handler.  The `palloc_high_first=1` boot token hands the machine's highest
frames out first; on an 8 GiB guest every frame the kernel hands out lies
above 4 GiB — the first is the top of the machine — the NIC's rings and
buffers, the page tables, the user pages, the page cache's frames among them.
`boot-r9-net-smoke-high-frames-x64` runs the net gate on that guest and
requires the line that says the first frame above 4 GiB was handed out; all 48
stages pass.

*The IOMMU check.*  The kernel had no IOMMU driver and did not know whether
the machine had one.  `acpi.rs` parses the DMAR table (the width of the
addresses devices form, each unit's register base and whether it covers every
function; an AMD IVRS table is noted, not parsed), `platform/q35/dmar.rs`
reads each unit's Global Status Register, and the boot line says what it found
— none; or each unit with translation on or off.  A unit found translating
gets a second line: the kernel programs no IOMMU and writes physical
addresses, which may not reach their frames on such a machine.
`boot-r9-net-smoke-iommu-x64` boots with qemu's emulated Intel IOMMU between
the devices and the memory: the kernel finds one unit at 0xfed90000, reads
translation off (devices form 47-bit addresses there), and all 48 stages pass
— an untranslated unit passes physical addresses through, as the hardware does
until software sets Translation Enable.

**The decision recorded (the owner's, before any driver relies on DMA through
an IOMMU a firmware left translating):** program identity contexts, or switch
translation off.  The kernel today changes nothing it finds.

### M13 — boot by EFI (`1403c60`)

Nothing in the kernel needed EFI: EFI hands a Multiboot 2 kernel the
structure a BIOS boot does, with two tags more.  `mb2.rs` reads the EFI system
table's address and, through it, the UEFI revision and the firmware's name;
the boot line says which boot it was.  The ISO carries the EFI boot entry when
the iso-builder is asked (`--efi`; the wrapper's `R9_UEFI`); the BIOS ISO is
byte-identical to before.
`boot-r9-net-smoke-uefi-x64` boots it under OVMF (`q35: boot: efi system table
0x3fcd1018, uefi 2.70, firmware "EDK II"`): all 48 stages pass, KVM and TCG.
On that boot OVMF places the NIC's BAR above 4 GiB by itself, and the device
window carries it.

**The decision recorded:** the ISO boots by BIOS and by EFI (GRUB, under
OVMF); how a disk-backed root boots is Phase 13's to decide (section 9), with
the EFI path now in the gate.

What getting there found, on this venue's GRUB 2.14 and OVMF 202608 (all three
are the gate's now):

- `grub-mkrescue -e` lets the EFI image REPLACE the BIOS entry unless
  `-eltorito-alt-boot` precedes it, and the new entry is floppy emulation
  unless `-no-emul-boot` follows: OVMF found nothing to load ("failed to load
  Boot0002 … Not Found").  The builder stages the image inside the ISO and the
  pinned xorriso wrapper adds the two options.
- `mtools`' `mcopy -s` copied the directories and not the binary, and said
  nothing.  The builder makes the directories, copies the file, reads it back.
- GRUB marks each module's text read-only through the firmware's memory
  attribute protocol, then writes into it: the relocator patches its own code
  template before booting a Multiboot 2 kernel.  On OVMF 202608 that is a
  page fault before the kernel starts.  The page tables of the halted guest
  (dumped through qemu's monitor) showed the relocator's text page read-only
  and executable, and the store that faulted went to a field inside it.  The
  gate's GRUB is built with one patch,
  `nix/grub2-efi-leave-module-pages-alone.patch`, that leaves the pages as the
  firmware mapped them.

### M6 — the heap grows (`23b863f`)

One QuickFit over as many as 64 extents: the static 32 MiB arena first, then
runs of frames from the page allocator, 32 MiB at a time (or a large block's
own size), reached through the kernel's map.  The side table grows in chunks
of 256 slots carved from the heap's own tail: 65536 slots at the most.  The
page allocator may take the heap's lock (a Roaring container's upgrade), so
the heap never takes the page allocator's with its own held: the shim asks for
an extent with the heap lock released, and never from inside the page
allocator's critical section (a per-cpu count in its sections); it also keeps
256 KiB in the tail ahead of exhaustion, so that bookkeeping has room to
allocate in when the run is taken.

`boot-r9-net-smoke-heap-growth-x64` boots with the `heapselftest=1` token and
requires its line: "49152 blocks of 2048 bytes live at once (96 MiB): the heap
grew from 32 MiB to 128 MiB, every block freed at once and as many taken back;
the side table grew from 256 to 49408 slots (193 chunks of the tail, 1544
KiB)".  All 48 stages pass, KVM and TCG; every other gate boots with growth
armed and behaves as before (their heaps never reach the end of the first
extent).

Found by the leg's first runs: a precedence slip that hid the published
supplier (`!raw == 0` is `(!raw) == 0`), and the extent's address taken from
the direct map, which does not reach the first gibibyte — on the gate's 1 GiB
guest that is where the run came from.

### What this venue taught (the method to reuse)

- **The KVM host's CPU forms 39 bits of physical address** (`/proc/cpuinfo`:
  "address sizes: 39 bits physical").  With `-cpu host` a BAR at 512 GiB is no
  address at all: its pages fault with the reserved-bit code.  511 GiB is the
  top of what can be tested here.
- **Firmware places BARs high here**: SeaBIOS from 8G of RAM up, OVMF on the
  1 GiB guest (448 GiB under KVM, 768 GiB under TCG).  The `nicbar=` token is
  for the 1 GiB BIOS guest, where SeaBIOS keeps the BAR low.
- **A kernel boot token is `key=value`, never a bare word.**  The boot line's
  pairs parser takes a word without `=` as a continuation of the pair before
  it, and a first word without one is a boot panic at `main.rs`'s bootconf
  parse.  (`faulttrace` as the first word panics the boot — not fixed here; it
  is not on any gate's command line.)
- **Miri aligns a byte vector to one byte.**  Tests that give the allocator a
  `vec![0u8]` arena and count the cursor must allow the alignment prefix.
- **A gate that asks its host for more than a boot measures it.**  The 1 GiB
  load touches about 3.7 GiB of the guest's memory, and on a guest backed by
  a sparse file as much again goes to the host's disk; a GitHub runner's
  limits are not known.  The large-memory gate reads the host and backs each
  guest by rule, refusing before any boot, by name, when the host cannot back
  the leg; CI runs its boot leg, and the load is the KVM host's.
- **Read CI status without `gh`**: the jobs API URL through WebFetch, with a
  fresh query parameter each time (15-minute cache).
- **Never type an action's commit pin.**  A misspelled checkout pin reached a
  commit (found before the push, folded into its commit); take it from a
  committed file programmatically.
- **Verify a commit that carries cut-down files from a clean worktree**
  (`git worktree add`, `nix develop <repo> -c cargo xtask check`): a split
  once cut a function's closing brace and only the next commit compiled.

### Limits that remain (recorded, not requirements)

- aarch64 publishes no heap supplier: its heap stays its first extent.  Its
  IOMMU (a SMMUv3 under `-machine iommu=smmuv3`) is neither read nor reported.
- The heap: 64 extents, 65536 table slots, and a first growth after the tail
  is exactly spent may still fail in the page allocator's own bookkeeping (the
  256 KiB of room makes that rare, not impossible).
- `find_run_excluding` walks a chunk's values under PAGE_ALLOC with IRQs
  masked; on a fragmented 128 GiB machine with no long run that is tens of
  milliseconds, once per growth.  The new extent's 32 MiB are then zeroed in
  the allocating context (not measured; milliseconds native, more under TCG),
  and the allocating path waits for it — an allocation that triggers a growth
  is not a constant-time operation.
- The side table's u16 index; the frame number's u32 (16 TiB, M11); a 1 TiB
  guest does not start on this host.
- STOR-13 stays Phase 13's: the storage device's own BAR and DMA.
- Outside the kernel, as in section 7: the user library's malloc caps; brk
  maps eagerly.
