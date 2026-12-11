# Plan 06-09 — `Tcompound`, `Tstream` & `Treclaim`: summary

**Status (2026-12-11).**  The three extended-semantics **host pins are
green** (`port/tests/aead_semantics.rs`, 8 tests).  `DIST-01`,
`DIST-02` and `DIST-05` are **not ticked**: the client-side stream
sender, the live `poll_sessions` grace timer, and the real tag-queue
scheduler wiring are still integration items.

## What landed (`69bd81b3`)

- **`Tcompound`/`Rcompound`:** `ExportSession::handle_compound`
  interprets `op_stream` as complete standard 9P request frames
  (`size type tag body`), validates the whole prefix-atomic shape
  before any side effect — `(Twalk|Tstat)*`, at most one mutator,
  trailing `Tread`/`Tclunk` on `FID_CURRENT` — and evaluates
  iteratively (no recursion).  `FID_CURRENT` is the ephemeral key in
  the session fid map; the reply's `result_stream` is the matching
  sequence of R frames.  A multi-mutator script is rejected with
  `num_completed=0`, `status=22` before execution.
- **`Tstream`/`Rstream`:** the message body now carries the pinned
  20-byte `StreamParamBlock` (`stream_id`, `offset`, `count`, flags,
  reserved) after the 8-byte handle, plus page-padded data.  The
  `ExportSession` handler opens a stream, refuses a data frame above
  the granted `EXT_STREAM_PRIO` credit, replenishes on an empty
  `Rstream` `CREDIT` update, and honors the requested 4 KiB-aligned
  offset.  Both request and reply ride `MeshLane::BulkPage`; the reply
  carries the new credit in `EXT_STREAM_PRIO`.
- **3-lane scheduler:** `LaneScheduler` keeps one 3-bit occupancy word
  and pops with `trailing_zeros()`, Control then Metadata then
  BulkPage, with a two-round bulk starvation bound.  The pin asserts
  the O(1) priority order and the bound.
- **`Treclaim`/`Rreclaim`:** `FidTable::reclaim` accepts an
  old-epoch `StatefulHandle`, verifies the 32-byte reclaim token
  (`crypto::session::reclaim_tag`/`reclaim_verify`), republishes the
  entry at the table's current epoch, and marks it in the shard's
  `reclaimed_fids` bitmap.  `ReclaimWindow` pins the default 30 s
  grace; `sweep_unreclaimed` then scrubs every active slot not marked.
  `LoopServer` answers `Treclaim` with the new-epoch handle (status 0)
  or a refused `Rreclaim` (status 1).

## Verification

| Check | Result |
|---|---|
| `cargo test -p port --test aead_semantics` | **8/8** |
| `cargo xtask test` | 1,993 passed, 0 failed, 4 ignored |
| `cargo xtask test-9p` | 26 legs / 366 tests |
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| `boot-r9-mesh-two-vm-a64` (fixed seam, TCG) | **PASS** — remote `hello`, pid 11 |

The gate regression was run after the Tstream codec changed; the mesh
mount path does not use Tstream, so the live sealed mount is unchanged.

## Open

- **Client-side `devmnt` stream sender:** the server side and the
  credit/offset semantics are pinned, but the production client that
  tracks `remaining_credit`, pauses on an empty credit window and
  resumes at the committed offset is not yet a `devmnt` API.  The host
  pin drives `Session`/`ExportSession` directly.
- **Live grace timer:** `ReclaimWindow` and `FidTable::sweep_unreclaimed`
  are pinned, but `poll_sessions` has no registered reclaim poller, so
  a live restarted server does not sweep at the deadline yet.
- **Scheduler wiring:** `LaneScheduler` is the O(1) primitive; the
  `Mnt`/`Session` tag queue does not consult it yet.
- **Handle model:** `ExportSession`/`SimpleVfs` use qid-path handles for
  the host stream pins; the real `FidTable`/`StatefulHandle` stream path
  is the client-sender integration above.

## Next

Finish the three integration items, then re-run the host suite and the
two-VM gates before ticking `DIST-01`/`DIST-02`/`DIST-05`.
