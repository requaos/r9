# Plan 06-10 — geometric spine, leases and volatility: summary (Part 1)

**Status (2026-12-11).**  In progress.  The core data structures, the
client cache and the concurrent-exporter/conv-pool work are landed and
green; the live multi-session `Tlease_revoke` transport/blocking path and
a live silent-drop pin remain open, so `DIST-03` and `DIST-04` are **not
ticked** yet.

## Landed

### Geometric chunk spine (`port/src/framestore.rs`)

Overflow banks now use a `node_stride` for each value width: the compact
32-byte two-word node is unchanged, while the 40-byte four-word node
pads to 64 and the 72-byte eight-word node pads to 128.  The bank's
counters move after the padded nodes, and every node still starts inside
one 4 KiB frame.  The `ds/src/tpht` crate stayed untouched and the one
`frame_ref` unsafe block is unchanged.  Unit pins cover four- and
eight-word home slots and overflow banks, including frame return on drop.

### `port/src/lease.rs` (`#[forbid(unsafe_code)]`)

- **`LeaseRecord`**, exactly 64 bytes / eight TPHT words: qid, lease
  generation, dirty-block bitmap, revoked range, mode/state, the inline
  reader array and a Roaring id.
- **`LeaseTable<S: TphtStore<8>>`** on a `FlattenedTphtShard<8, NoProbe,
  S>` and `LockRank::DevMid`.  `acquire_read`, `upgrade_write`,
  `on_revoke_ack`, `poll_timeouts`, `release`, `is_client_fenced`,
  `readers` and `record`.
- **Reader cohorts:** up to four readers stay inline; the fifth builds a
  `ClientSet::Roaring` bitmap in the table's side map.  The common case
  allocates nothing.
- **Writer upgrade:** `sharers \ {writer}` exactly; a callback tag in
  `0x8000..=0xFFFE`; a `RevokePlan::message()` encoding one
  `start_le[4] end_le[4]` block range.  Acks remove one sharer at a time;
  the last ack grants the exclusive lease.
- **Timeout:** `poll_timeouts(now)` fences only the unacknowledged
  `client_id`s, bumps the generation, grants the writer and leaves
  sibling tenants on other qids untouched.
- **`LeaseCache`:** immutable/leased page cache, per-qid lease
  generation, dirty-block bitmap, revoke-range flush, volatile bypass.
- **`page_aligned`:** volatile classes request unpadded frames.

### Client `devmnt` volatility (`DIST-04`)

`devmnt::Volatility` records the qid behind each fid, the
`EXT_QID_VOLATILITY` class and generation, and the page cache.
`Mnt::read` returns a cached immutable/leased page without a `Tread`;
`Mnt::write` invalidates the written range and marks leased blocks
dirty.  `Mnt::service_callbacks` drains the server queue: a
`Tlease_revoke` flushes `[start, end)` and sends `Rlease_ack` carrying
the callback's tag.  The sealed adapter records the class from
`Rwalk`/`Ropen`/`Rcreate`/`Rattach`.

`exportfs::ExportVfs` gained a `volatility` default (immutable), and
`ExportSession` seals the `EXT_QID_VOLATILITY` record on the reply that
names a qid.  The loopback additionally classifies `data0`..`data6` as
immutable and `data7` as volatile, which drives the live pin.

### Concurrent `#m` exporter, conv hygiene (`NCONV = 64`)

- `MeshListener` keeps the announced `#I/tcp` conv open across accepts
  and opens a fresh `listen` per call.
- `export` dispatches every accepted connection to an eight-worker
  `kproc` pool through a bounded work queue; without kproc hooks it
  falls back to the old inline serve.
- `ChanGuard` closes clone/listen chans on every error path; the
  `ChanRead`/`ChanWrite` halves close exactly once on drop or
  `MntIo::close_chan`, so failed `mount_once`/`accept` retries cannot
  leak a conv.
- Factotum-authenticated workers receive a pre-opened RPC chan cloned
  from the ctl context (a kproc has no namespace of its own).
- `NCONV` is 64 (the `PENDING_CONVS` bit-word bound).
- Mesh TCP sessions arm `keepalive 5000` immediately after Established
  on both the accept and connect paths.

## Verification

| Check | Result |
|---|---|
| `cargo test -p port --test aead_lease` | **6/6** |
| `port` lib tests (framestore + live loopback cache + callbacks) | **429/429, 1 ignored** |
| `cargo xtask test` | 2,020 passed, 0 failed, 4 ignored (twice) |
| `cargo xtask test-9p` | 28 legs / 378 tests (twice) |
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| fixed two-VM aarch64 gate (TCG) | **PASS** |
| QEMU L2 `stream` gate (HVF) | **PASS** |
| three-host `vde` chain (HVF) | **PASS** |
| `UNSAFE-AUDIT.md` | 0 new unsafe sites (lease is `#[forbid]`, framestore keeps one) |

## Open before `DIST-03`/`DIST-04` tick

- **Live lease transport/blocking:** the table, the encoded
  `Tlease_revoke`, the callback flush and the ack are pinned, but no
  server loop yet owns a registry of per-connection Control senders and
  blocks a writer's `Topen` until acks/timeout.  The mesh exporter's
  workers each own one `ExportSession`; cross-session revoke delivery
  needs a shared `LeaseTable` plus a per-connection outbound queue.
- **Silent-drop pin:** both mesh paths arm keepalive, but a live
  killed-peer test that asserts a blocked reader wakes with
  `Etimedout`/`Eio` is not yet in `aead_lease`.
- **Concurrent star gate:** the exporter queue and 64-conv pool are
  pinned, and the existing gates pass with the worker pool; a dedicated
  two-clients-one-exporter star gate (the `06-08-RED.log` failure shape)
  is still to be added.
- **2 MiB promotion** of immutable pages and **`PAGE_ALIGNED == 0`
  transmission** for volatile writes are cache-policy helpers only; the
  sealed frame flags are not yet branched on volatility.
