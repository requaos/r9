# Plan 06-09 — `Tcompound`, `Tstream` & `Treclaim`: summary

**Status (2026-12-11).** All three extended-semantics requirements are
green at the host seam **and** over the live in-kernel `9P2000.aead`
loopback.  `DIST-01`, `DIST-02` and `DIST-05` are ticked.

## What landed

### `Tcompound` / `Rcompound` (`DIST-01`, `69bd81b3`)

`ExportSession::handle_compound` interprets `op_stream` as complete
standard 9P request frames (`size type tag body`), validates the whole
prefix-atomic shape before any side effect — `(Twalk|Tstat)*`, at most
one mutator, trailing `Tread`/`Tclunk` on `FID_CURRENT` — and evaluates
iteratively (no recursion).  `FID_CURRENT` is the ephemeral key in the
session fid map; the reply's `result_stream` is the matching sequence of
R frames.  A multi-mutator script is rejected with `num_completed=0`,
`status=22` before execution.  Request and reply ride
`MeshLane::Metadata` (the server opens/seals the compound pair on that
lane); `TCOMPOUND` is classified as Metadata in the client egress
scheduler.

### `Tstream` / `Rstream` (`DIST-02`, `69bd81b3` + integration)

- **Shared server engine:** `exportfs::StreamEngine` owns the
  open/data/credit/fin state machine for both the sealed export session
  and the in-kernel loopback server.  The state records the qid,
  readable/writable mode, the outstanding credit and the committed
  cursor.  `OPEN_READ`/`OPEN_WRITE` are open-time flags; `DATA` frames
  are direction-neutral (non-empty payload = write, empty = read).
- **20-byte `StreamParamBlock`:** `stream_id`, `offset`, `count`,
  `flags`, `reserved`, carried after the 8-byte handle.  The codec now
  validates the padded data tail against `count` (not the last nonzero
  byte), and accepts a payload-free read request.
- **Client sender (`devmnt::Mnt`):** `stream_open`, `stream_open_at`,
  `stream_write`, `stream_read`, `stream_fin`, `stream_committed`.
  `stream_write` sends 4 KiB chunks, never above the granted window; on
  exhaustion it sends an empty credit frame and pauses until the empty
  `Rstream` reply replenishes the window.  A replay after a drop skips
  the committed prefix, so no page is sent twice.  `ClientSealed`
  records the `EXT_STREAM_PRIO` value from every sealed `Rstream` and
  exposes it through the `StreamCredit` hook.
- **Live path:** the loopback's `SealedWriteIo` translates the plaintext
  fid to the real `StatefulHandle` from the `FidTable`, seals the
  request on BulkPage, and rewrites the body's handle field; the
  server resolves that handle, drives `StreamEngine`, and seals the
  reply on BulkPage with the credit TLV.  `LoopVfs` gives the synthetic
  tree a sparse write overlay so a live stream write reads back.
- **O(1) 3-lane scheduler:** `LaneScheduler` keeps one 3-bit occupancy
  word and pops with `trailing_zeros()`, Control then Metadata then
  BulkPage, with a two-round bulk starvation bound.  It is wired into
  the real `Mnt` tag path: `send_lane` queues per lane, and the writer
  token holder drains every marked lane in scheduler order.  A
  threaded pin holds the writer token, queues a BulkPage frame then a
  Control frame, releases, and asserts Control reaches the wire first.

### `Treclaim` / `Rreclaim` (`DIST-05`, `69bd81b3` + integration)

`FidTable::reclaim` accepts an old-epoch `StatefulHandle`, verifies the
32-byte reclaim token (`crypto::session::reclaim_tag` /
`reclaim_verify`), republishes the entry at the table's current epoch,
and marks it in the shard's `reclaimed_fids` bitmap.  `ReclaimWindow`
pins the default 30 s grace; `sweep_unreclaimed` scrubs every active
slot not marked.  `LoopServer` answers `Treclaim` with the new-epoch
handle (status 0) or a refused `Rreclaim` (status 1).

The grace timer is now live: `fid::open_reclaim_window` arms a weak
table reference and deadline, and `fid::poll_reclaims` is driven by
`devmnt::poll_sessions(now_ms)` on every arch tick.  A live pin arms the
window on the loopback's real table, reclaims one of two old handles,
checks nothing is swept at 30,999 ms, and asserts at 31,000 ms that the
unreclaimed slot is gone while the reclaimed handle still resolves.

## Verification

| Check | Result |
|---|---|
| `cargo test -p port --test aead_semantics` | **8/8** |
| `port` lib tests (`devmnt` lanes, `aead_loop` live stream/reclaim) | **8/8 loopback, 2/2 push** |
| `cargo xtask test` | 1,997 passed, 0 failed, 4 ignored (twice) |
| `cargo xtask test-9p` | 26 legs / 366 tests (twice) |
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| `boot-r9-mesh-two-vm-a64` (fixed seam, TCG) | **PASS** — remote `hello`, pid 11 |
| `cargo xtask gate --stream` (QEMU L2, HVF) | **PASS** |
| `cargo xtask gate --three-vm-vde` (A→B→C) | **PASS** |

The fixed and both L2 venue gates were run after the `Mnt` egress
scheduler and the stream codec changes.

## Notes / follow-ups

- `Tcompound` is pinned against `Session`/`ExportSession` directly; the
  base `Mnt` client has no public compound convenience API yet.  The
  semantics and lane are pinned server-side.
- The mesh `ExportSession` remains body-fid keyed (single-client export
  with echoed handles); the real `FidTable`/`StatefulHandle` stream path
  is exercised live through the in-kernel loopback server.
- `Treclaim` carries the 32-byte credential in its body
  (`client_token`), not in an `EXT_CAP_TOKEN` TLV; the server verifies
  it before any slot is restored.
