# Plan 06-10 — geometric spine, leases and volatility: summary (Part 2)

**Status (2026-12-11).**  `DIST-03` is **ticked**: the live two-session
revoke, blocking writer, ack grant and per-client timeout fence are
green over real sealed Control frames, and the mesh exporter shares the
frame-backed lease hub across workers.  `DIST-04` remains open for the
volatile unpadded transmission and 2 MiB promotion.  Silent-drop is now
live: `devip::read_deadline` parks with a timed arch hook and returns
`connection timed out` for a silent peer, and the mesh sets a 30 s read
deadline beside the 5 s keepalive.  Part 1 (spine, table, cache, exporter,
`NCONV=64`, keepalive) is unchanged.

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

### Live lease transport and fencing (`DIST-03`)

- **`LeaseHub<S>`** wraps one `LeaseTable` and a per-client
  `LeaseControl` sink registry.  `request_write` sends the encoded
  `Tlease_revoke` to exactly `sharers \ {writer}` (the sinks are cloned
  out before sending, so two writers cannot deadlock on the registry),
  and `wait` blocks until the last ack or the 5 s deadline.  On the
  deadline `poll_timeouts` fences only the silent ids and grants the
  writer.
- **`SessionControl`** seals the callback on `MeshLane::Control` through
  the target connection's shared `ExportSession` and writer half.
- **`ExportSession`** now drives the broker: a read `Topen` joins the
  lease, a write `Topen` sends the revokes and blocks in `wait`, a
  `Tclunk` releases, an `RleaseAck` routes to `on_revoke_ack`, and a
  fenced client's every request is refused with `Rerror`.
- The mesh exporter installs one shared hub per boot; each worker
  registers its `SessionControl` under a fresh `client_id` and
  deregisters on every exit path.  The hub's table is built over
  `FrameStore<ArchFrames>`, so the kernel table never uses the heap
  store; both arches register the factory at boot.
- **Live pin:** two real sealed sessions share a hub.  Client 2 holds a
  read lease; client 1's write `Topen` blocks.  The hub's callback is
  read off Control by client 2, acked, and only then does client 1's
  `Ropen` complete and the table become `Exclusive`.  The hub pins add
  the exact send list, the multi-thread block and the timeout fence with
  a sibling qid still usable.

### Client read deadline (silent-drop, live)

`Mnt` has `set_read_timeout`/`read_timeout` and `MntIo` has
`read_deadline` (default: the blocking read).  `frame_one` passes the
timeout to the transport.  `ChanRead` routes it to
`devip::read_deadline`, which reaches the TCP read's new timed block:
`DevipHooks.block_timeout` parks until the arch's `proc::kproc_sleep_ms`
or a socket wake, and the loop returns `connection timed out` at the
deadline.  Both arches register the hook.  The mesh mount sets 30 s
beside the 5 s TCP keepalive.  Pins: the host `Mnt` deadline error and a
`devip` silent-listener read that advances the scripted clock and
returns the donor's Etimedout text (no wedged reader).

## Verification

| Check | Result |
|---|---|
| `cargo test -p port --test aead_lease` | **8/8** |
| `cargo test -p port --test aead_semantics` | **10/10** (including the live two-session revoke) |
| `port` lib tests (framestore + live loopback cache + callbacks + deadline) | **435/435, 1 ignored** |
| `cargo xtask test` | 2,034 passed, 0 failed, 4 ignored |
| `cargo xtask test-9p` | 28 legs / 386 tests |
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| fixed two-VM aarch64 gate (TCG) | **PASS** |
| QEMU L2 `stream` gate (HVF) | **PASS** |
| three-host `vde` chain (HVF) | **PASS** |
| `UNSAFE-AUDIT.md` | 0 new unsafe sites (lease is `#[forbid]`, framestore keeps one) |

## Open before `DIST-04` ticks

- **Concurrent star gate:** the exporter queue and 64-conv pool are
  pinned, and the existing gates pass with the worker pool and the live
  two-session revoke; a dedicated two-clients-one-exporter QEMU star
  gate (the `06-08-RED.log` failure shape) is still to be added.
- **2 MiB promotion** of immutable pages and **`PAGE_ALIGNED == 0`
  transmission** for volatile writes are cache-policy helpers only; the
  sealed data-body codec still pads every write body and sets
  `PAGE_ALIGNED`, so volatile writes need a codec/flag branch next.
