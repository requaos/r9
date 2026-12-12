# Plan 06-10 — geometric spine, leases and volatility: summary

**Status (2026-12-11).**  Complete.  `DIST-03` and `DIST-04` are
ticked: the live two-session revoke, blocking writer, ack grant and
per-client timeout fence are green over real sealed Control frames; the
client cache serves immutable repeats with no `Tread`, flushes leased
ranges on revoke, never caches volatile qids, and transmits volatile
data unpadded with `PAGE_ALIGNED == 0`; 2 MiB immutable runs promote;
the mesh exporter shares the frame-backed lease hub across concurrent
workers; silent-drop reads time out on both arches; and the
two-client star gate passes.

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

### Volatile unpadded data, 2 MiB promotion and the star gate

- `msg::page_aligned` forces `PAGE_ALIGNED` clear for an
  `EXT_QID_VOLATILITY` class of `0x80`, and `take_data` /
  `take_stream_tail` accept the unpadded form (`count == data.len()`).
  `SealedWriteIo` skips `pad_client_body` and adds the volatile record
  for `Twrite`/`Tstream`; `ExportSession` and `LoopServer` emit an
  unpadded `Rread`/`Rstream` with the same record for a volatile qid.
  Pins: the codec accepts the 2-byte body and reports it unpadded with
  the volatile record, and a live loopback volatile write reads back.
- `LeaseCache` tracks promoted 2 MiB runs: `promotion_candidate` scans
  the immutable qid's cached pages for 512 contiguous 4 KiB pages,
  `promote` marks the run and `is_promoted` reports it; a lease
  generation change or a revoke drops an intersecting run.  The run is
  a policy marker for the page-cache superpage path, not a new mapping
  in this plan.
- The two-client star gate (`boot-r9-mesh-three-vm-vde-star-a64`,
  `cargo xtask gate --three-vm-vde-star`) runs B and C mounting A
  concurrently over vde: the announcer stays open, each accepted
  connection gets its own worker, and both clients run A's ELF64.

## Verification

| Check | Result |
|---|---|
| `cargo test -p port --test aead_lease` | **9/9** |
| `cargo test -p port --test aead_semantics` | **10/10** (including the live two-session revoke) |
| `port` lib tests (framestore + live loopback cache/volatile + callbacks + deadline) | **437/437, 1 ignored** |
| `cargo xtask test` | 2,038 passed, 0 failed, 4 ignored |
| `cargo xtask test-9p` | 28 legs / 388 tests |
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| fixed two-VM aarch64 gate (TCG) | **PASS** |
| QEMU L2 `stream` gate (HVF) | **PASS** |
| three-host `vde` chain (HVF) | **PASS** |
| three-host `vde` star, B+C concurrent (HVF) | **PASS** |
| `UNSAFE-AUDIT.md` | 0 new unsafe sites (lease is `#[forbid]`, framestore keeps one) |

## Follow-ups

- The 2 MiB promotion is the cache-policy marker; the architecture's
  superpage fault path can consume it in a later page-cache phase.
- The star gate is committed as a separate app/CI job; the chain gate
  remains the certified 3-host shape.
