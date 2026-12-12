# Plan 06-11 — union mounts, healthy replicas, the ring and Owner Stop 2

**Status (2026-12-12).**  The Wave 2 live items are landed and verified:
the union coordinator is wired into `namec`, the sealed transport rebind
swaps a fresh Noise session and resumes `Treclaim`/`Tstream`, the
per-connection ring node has a live kernel consumer, and the `-smp 2`
gate exercises the healthy-replica bitmap and ring mapping.  `DIST-06`,
`DIST-08` and `DIST-12` stay **unticked only for the Owner Stop 2
approval**, not for a missing host/live item; the two residuals are named
at the end.  This is the pause required by the plan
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
- `UnionResolver` erases the TPHT store, so `pgrp` can hold the arch's
  frame-backed table without naming it.

### Live union integration

`Pgrp` builds a per-mount-point coordinator from the union chain
(head-first priorities, `MNT_MESH_SOFT` flags) through the arch
`set_union_hooks` factory.  The arch registers
`UnionTable<FrameStore<ArchFrames>>`; a host test installs the boxed
store factory.  `namec::walk_one_union` and the multi-component
`namec_walk` ask the coordinator which member wins and return that
member's walked chan; a cached route walks only the cached layer.  The
sequential chain walk remains the fallback when no factory is
registered or a child inherited a namespace without the route cache.

### `#m` healthy replicas (`DIST-12`)

`mark_health(id, up)` maintains a live `RoaringBitmap` and bumps
`healthy_generation` on every transition.  `#m/healthy_replicas` walks,
opens read-only and reads `# gen=N` plus the healthy ids;
`#m/ctl health <id> up|down` performs the transition.

### File-backed ring (`DIST-08`, D-12)

The five-argument `segattach(attr, class, va, len, fd)` has a real
file-backed class: `Class::Ring` maps shared pages, `Chan` carries the
`Option<SharedId>` the ring fd names, and `sys_segattach` resolves the
fd's `Chan`, verifies the segment is live, and installs that handle in
the `AttachedSeg`.  `#m/ring` and `#m/<conn>/ring` create the segment
through the arch `RingHooks` (`sharedseg::create`/`alive`/`release`) and
hand the fd to `segattach_fd`; `namec::close_chan` releases the fd's
reference, while a live consumer's `ring::hold` defers the free.

`#m/<conn>/ring` is the per-connection name.  `MESH_CONN_DIR` carries
the mount id; `open` refuses an unknown connection, creates the segment,
and registers it in `CONN_RINGS`.  `MappedRing` is the same SQ/CQ
protocol over the arch `RingKernelHooks` word accessors (a first-use
page is allocated and kernel-aliased by `sharedseg`), so `port/src/ring.rs`
stays `#[forbid(unsafe_code)]`.

The kernel consumer is live: `RingConsumer::service`/`MappedRing::service`
dispatch `OP_WRITE`/`OP_READ`/`OP_FLUSH` through a `RingIo`; the mesh
`ring-serve` kproc polls each connection's `MappedRing` and backs the
`RingIo` with the mount root's 9P reads/writes.  A malformed descriptor
completes `EINVAL` without touching the arena.

### Live `segattach_fd` mapping and ring consumer

`#m/ring` and `#m/1/ring` are in the aarch64 bootfs.  The L2 stream
gate runs `/arm64/bin/ringtest` on B after the mount/exec:

- it opens `#m/ring`, maps the same descriptor twice with
  `segattach_fd`, writes the ring magic through one mapping, reads it
  through the other (`0x52534e494f523931`), checks the descriptor page
  is shared, detaches both and closes the fd;
- it then opens `#m/1/ring` (the first mesh mount), submits an
  `OP_FLUSH` descriptor through the mapped SQ and reaps the kernel
  consumer's completion (`tag 0x1234 status 0`).

The gate's B leg prints
`ringtest: mapped 0x… and 0x…; the second mapping reads 0x52534e494f523931`
and `ringtest: the live ring consumed tag 0x1234 status 0`, then
`ringtest ok`.

### Sealed transport rebind (`Treclaim` + `Tstream` resume)

The loopback server appends each handle's 32-byte reclaim token as
`EXT_CAP_TOKEN` on `Rattach`/`Rwalk`; `ClientSealed` records it per fid.
`Mnt::reclaim(fid, target_epoch)` replays `Treclaim` with the old handle
and token, parses `Rreclaim`, and adopts the new-epoch handle.

`aead_loop::rebind_mount`/`rebind_mount_noise` negotiate and finish a
fresh Noise session over new halves (`#m/ctl rebind <mount_id> <ip>
<port>` dials the new endpoint), swap the live `Mnt`'s transport in
place (`SealedTransport`), replay `Treclaim` for every active handle,
and reopen every open stream at its last committed 4 KiB cursor with
`stream_open_at`.  The loopback `Rversion` now carries the D-05
`epoch[2]` tail, and a clunked fid is forgotten so it is not replayed.
The live pin walks a file, starts a write stream and commits 8 KiB,
clunks a spare fid, restarts the table at epoch 2, rebinds to a fresh
link, verifies the open fid reads through the reclaimed handle, and
replays the rest of the buffer from the committed cursor.

## Verification

| Check | Result |
|---|---|
| `cargo test -p port --test union_test` | **8/8** |
| `cargo test -p port --test mnt_ring_test` | **9/9** |
| `cargo test -p port --test semantics_smp2` | **1/1** |
| `cargo xtask test` (twice) | 2,379 passed, 0 failed, 4 ignored |
| `cargo xtask test-9p` (twice) | 32 legs / 422 tests |
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| fixed two-VM aarch64 gate (TCG) | **PASS** |
| QEMU L2 `stream` gate, with live mapping + consumer (HVF) | **PASS** |
| `boot-r9-smp-stress` (`-smp 2`, health + ring, twice) | **PASS** |
| `06-WAVE-2-PORT-DIFF.patch` | 32 files under `port/src/` |

## Residuals (not blocking the stop)

- **Authenticated UDP endpoint roaming:** the `#m/ctl rebind` path swaps
  a TCP transport; the `MeshRouteHeader` Stage-1 + Stage-2 MAC update
  for a new source `(ip, port)` is not exercised because the mesh
  transport in this era is TCP.  The TCP rebind + `Treclaim` + `Tstream`
  resume are live.
- **Live soft-mount deadline:** `UnionProbe` reports `TimedOut` and the
  coordinator degrades/bypasses a soft layer (host-pinned), but the
  kernel `ChainProbe` walks synchronously; a wedged remote walk is
  bounded by the mount's read deadline rather than a per-probe timer.
