# Plan 06-11 — union mounts, healthy replicas and the ring: summary (partial)

**Status (2026-12-11).**  Wave 2 host semantics are green; the plan is
**not complete**.  `union.rs`, the `#m` healthy-replica bitmap and the
ring core/design are landed and pinned.  The live
`/dev/mnt/<conn>/ring` `segattach` node, `Mnt` transport rebind with
`Treclaim`/`Tstream` resume, and the two-CPU `-smp 2` semantics gate are
still open, so `DIST-06`, `DIST-08` and `DIST-12` are **not ticked**.
This is the **Owner Stop 2** pause required by the plan
(`autonomous: false`).

## Landed

### `port/src/union.rs` (`#[forbid(unsafe_code)]`)

- `UnionLayer`: priority, dynamic/soft flags, `degraded` atomic,
  generation and a Roaring `entry_hashes` skip filter of
  `(parent_qid, name)` hashes.
- `UnionProbe`: the injected parallel-dispatch seam; the table gives it
  the matching layers and gets answers in completion order.
- `UnionTable`: highest-priority answer wins; among equal priorities the
  earliest completion wins (D-11); non-matching static layers are never
  probed; dynamic layers probe without a published filter.
- 32-byte `UnionRouteEntry` in a quotiented
  `FlattenedTphtShard<4>` with a 4-bit use clock; `advance_clock` evicts
  routes older than the window; a layer generation change or a degraded
  soft layer invalidates a cached route.
- `MNT_MESH_SOFT` (`0x20`) is a real mount flag: `Pgrp::bind` preserves
  it, `MMASK` accepts it, and a soft layer that exceeds its probe budget
  is marked degraded, bypassed on later walks, and restored by
  `mark_healthy`.  A fully degraded union returns `TimedOut` without a
  probe instead of wedging.

### `#m` healthy replicas (`DIST-12`)

`mark_health(id, up)` maintains a live `RoaringBitmap` and bumps
`healthy_generation` on every transition.  `#m/healthy_replicas` walks,
opens read-only and reads `# gen=N` plus the healthy ids;
`#m/ctl health <id> up|down` performs the transition.

### File-backed ring segment (`Class::Ring`, `segattach_fd`)

The five-argument `segattach(attr, class, va, len, fd)` now has a real
file-backed class: `Class::Ring` maps shared pages, `Chan` carries the
`Option<SharedId>` the ring fd names, and `sys_segattach` resolves the
fd's `Chan`, verifies the segment is live, and installs that handle in
the `AttachedSeg`.  `#m/ring` creates the segment through the arch
`RingHooks` (`sharedseg::create`/`alive`/`release`) and hands the fd to
`segattach_fd`; `namec::close_chan` releases the fd's reference.  Host
pins: `Class::Ring` is shared, `#m/ring` opens with a live segment handle,
and the anonymous classes still require `fd == -1`.  The live
`segattach_fd` mapping/transfer and the ring consumer remain.

### Live `segattach_fd` mapping

`#m/ring` is in the aarch64 bootfs, and the L2 stream gate runs
`/arm64/bin/ringtest` on B after the mount/exec: it opens `#m/ring`,
maps the same descriptor twice with `segattach_fd`, writes the ring
magic through one mapping, reads it through the other
(`0x52534e494f523931`), checks the descriptor page is shared, detaches
both and closes the fd.  The gate's B leg prints
`ringtest: mapped 0x… and 0x…; the second mapping reads 0x52534e494f523931`
and `ringtest ok`.  The kernel/NIC consumer of the ring pages and the
per-connection `/dev/mnt/<conn>/ring` name remain.

### Live reclaim replay (`Treclaim`)

The loopback server now appends the handle's 32-byte reclaim token as
`EXT_CAP_TOKEN` on `Rattach`/`Rwalk`; `ClientSealed` records it per fid.
`Mnt::reclaim(fid, target_epoch)` replays `Treclaim` with the old handle
and token, parses `Rreclaim`, and adopts the new-epoch handle in the
sealed adapter.  The live pin allocates a data0 handle at epoch 1,
restarts the table at epoch 2, overwrites the client's fid handle with
the old one, reclaims, and reads the same open fid through the new
handle.  The Noise transport swap and `Tstream` resume remain.

### Transport rebind seam

`Mnt::rebind(io_r, io_w)` swaps both transport halves under a live
session while keeping every fid, tag and negotiated field; it refuses
while a reader/writer is active and closes the old halves.  The host pin
negotiates, attaches, walks and reads a file, swaps the transport, and
reads/clunks the same fid through the new half.  The sealed
Noise+`Treclaim` replay and `Tstream` resume are the remaining rebind
steps.

### Ring (`DIST-08`, D-12)

`06-11-RING-DESIGN.md` fixes the 4 KiB header, SQ/CQ 64-byte
descriptors, data arena, SPSC Acquire/Release ordering, doorbells and the
hostile-descriptor bounds rules.  `port/src/ring.rs`
(`#[forbid(unsafe_code)]`) implements that protocol over the safe atomic
words: submit/complete, wrap/full/empty, hangup, payload/opcode checks,
and `EINVAL` completion for an out-of-bounds descriptor without touching
the arena.

## Verification

| Check | Result |
|---|---|
| `cargo test -p port --test union_test` | **8/8** |
| `cargo test -p port --test mnt_ring_test` | **5/5** |
| `cargo xtask test` | 2,314 passed, 0 failed, 4 ignored |
| `cargo xtask test-9p` | 32 legs / 416 tests |
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| fixed two-VM aarch64 gate (TCG) | **PASS** |
| QEMU L2 `stream` gate, including live `ringtest` (HVF) | **PASS** |
| `06-WAVE-2-PORT-DIFF.patch` | 19 files under `port/src/` |

## Open before `DIST-06`/`DIST-08`/`DIST-12` tick

- **Live ring node:** `/dev/mnt/<conn>/ring` over
  `segattach(SG_SHARED, …)` needs the arch `SharedSegment` mapping
  exposed to the `#M` node; the design and safe ring protocol are ready.
- **Transport rebind/roaming:** the plain `Mnt::rebind` seam is in (it
  swaps both halves and preserves every open fid; host pin).  The sealed
  session swap keyed by `NodeId`, the `Treclaim` token replay (the client
  still needs the per-handle/`EXT_CAP_TOKEN` handoff), `Tstream` 4 KiB
  resume, and the authenticated UDP `MeshRouteHeader` endpoint update
  remain.
- **Two-CPU semantics gate:** `-smp 2` compound/stream/lease/union/
  soft-mount/link-drop/rebind/ring gate, then `06-OWNER-STOP-2` sign-off.
- **Union integration:** the coordinator is host-pinned; wiring it into
  `namec::walk_one_union` for real mount chains (with a kernel
  `UnionProbe`) is the live step.
