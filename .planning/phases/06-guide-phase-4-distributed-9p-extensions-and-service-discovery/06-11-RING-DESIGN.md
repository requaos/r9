# 06-11 ring-bypass design (`DIST-08`, D-12)

**Status:** design fixed before code, 2026-12-11.  The host ring pins and
the `#M` node follow this document; the `segattach(attr, class, va, len,
fd)` mapping uses the existing Phase 9 shared-segment path.

## Address space

`/dev/mnt/<conn>/ring` is one shared segment, mapped read/write by
`segattach(attr, class, va, len, fd)` — the five-argument ABI of
2026-12-11: `attr` 0, `class` the NUL-terminated class name, `va` 0 and
`fd` the ring node's descriptor (the kernel's anonymous `memory` and
`shared` classes require `fd` -1; 06-11 wires the ring's file-backed
class).  The segment is 4 KiB aligned and whole pages.  Three regions,
all little-endian:

| Region | Offset | Size | Contents |
|---|---|---|---|
| header | 0 | 4 KiB | `RingHeader` (below), zero-padded |
| descriptors | 4 KiB | `entries * 64` | `RingDesc` entries, 64-byte cache lines |
| data | after descriptors, page-rounded | `data_len` | request/response payload arena |

`entries` is a power of two in `2..=4096`; the SQ descriptors start at
`desc_off` and the CQ descriptors at `desc_off + entries * 64`;
`data_len` is a multiple of 4 KiB.  The file's `len` is the sum of the three rounded regions.  No
region may overlap another, and every descriptor's `buf_off`/`len` must
lie wholly inside the data arena.

## Header (first 64 bytes; the rest is reserved zero)

| Offset | Field | Type | Meaning |
|---|---|---|---|
| 0x00 | `magic` | `u64` | `0x5253_4e49_4f52_3931` (`"R9RING01"` LE) |
| 0x08 | `version` | `u32` | 1 |
| 0x0c | `entries` | `u32` | descriptor count (power of two) |
| 0x10 | `desc_off` | `u32` | 4096 |
| 0x14 | `data_off` | `u32` | page-rounded after descriptors |
| 0x18 | `data_len` | `u32` | arena bytes |
| 0x1c | `sq_head` | `u32` | producer-owned, consumer reads |
| 0x20 | `sq_tail` | `u32` | producer's doorbell (Release) |
| 0x24 | `cq_head` | `u32` | consumer-owned, producer reads |
| 0x28 | `cq_tail` | `u32` | consumer's completion doorbell (Release) |
| 0x2c | `flags` | `u32` | bit 0 = enabled, bit 1 = hung up |
| 0x30 | `sq_seq` | `u32` | producer wrap counter (diagnostics) |
| 0x34 | `cq_seq` | `u32` | consumer wrap counter |
| 0x38 | `reserved` | 8 bytes | zero |

The indices are free-running `u32`s; entry `i` lives at
`desc_off + (i & (entries - 1)) * 64`.  A ring is empty when
`sq_head == sq_tail` (SQ) or `cq_head == cq_tail` (CQ); full when
`tail - head == entries`.  Subtraction is wrapping.

## Descriptor (64 bytes)

| Offset | Field | Type | Meaning |
|---|---|---|---|
| 0x00 | `opcode` | `u8` | 1 = read, 2 = write, 3 = flush |
| 0x01 | `flags` | `u8` | bit 0 = response |
| 0x02 | `status` | `i16` | 0 pending; negative errno on completion |
| 0x04 | `len` | `u32` | payload bytes (≤ `data_len`) |
| 0x08 | `buf_off` | `u32` | arena offset |
| 0x0c | `tag` | `u32` | caller cookie, echoed |
| 0x10 | `reserved` | 8 bytes | zero |
| 0x18 | `reserved2` | 32 bytes | zero, cache-line padding |

The kernel validates every descriptor before touching the arena:
`opcode` in `1..=3`, `len <= data_len`, `buf_off <= data_len`,
`buf_off + len <= data_len`, and the arena range not wrapping.  An
out-of-bounds descriptor completes with `status = -EINVAL` without the
kernel touching the arena; a hostile user can never make the kernel read
or write outside the mapped segment.

## Ordering and doorbells

Single producer (user) / single consumer (kernel) per ring.

- Producer: write the descriptor and its payload, then `sq_tail.store(tail+1, Release)`.
- Consumer: `sq_tail.load(Acquire)`, read `sq_head` entries, process,
  write the CQ descriptor + status, then `cq_tail.store(tail+1, Release)`.
- Producer: `cq_tail.load(Acquire)` to reap.
- No locks; all indices and statuses are atomics.  A descriptor is never
  reused until its completion has been consumed.
- `flags & ENABLED` gates the whole ring; `HUNGUP` makes further
  submissions fail with `Eio`.

## Kernel node

`#M` walk to `/dev/mnt/<conn>/ring` creates a per-connection synthetic
chan.  Its `read`/`write` only expose the header's flags/doorbell state;
the data path is the mapped segment.  `segattach` maps the same pages the
node owns.  On connection close the segment is unmapped and zeroized
before the pages return to the page cache.  The node holds no unsafe
code; the arch's `SharedSegment` supplies the mapping.

## Host pins

`port/tests/mnt_ring_test.rs` exercises the same header/descriptor code
over a heap-backed `Arc<RingShared>`: submission/completion, full/empty
boundaries, wrap, out-of-bounds rejection, and hostile `len`/`buf_off`
values.  The live `segattach` transfer is the two-CPU semantics gate.
