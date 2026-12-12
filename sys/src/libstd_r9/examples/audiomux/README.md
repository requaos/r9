# audiomux

The r9 Network-Unified Synchronized Audio engine
([`docs/r9-network-audio.md`](../../../../../docs/r9-network-audio.md)): a
pure-Rust, `#![forbid(unsafe_code)]` 9P2000 server and multi-endpoint
synchronizer. No C audio backend, no ALSA, no CoreAudio.

## Files

* `/dev/audio` — interleaved PCM in, mixed from every open client.
* `/dev/audioctl` — one command per line:

  ```text
  speed <rate>
  channels <1|2|6>
  bits <16|24>
  volume <0..100>
  add-sink <name> <rtt_ms> <drift_ppb> [hw_delay_ms]
  remove-sink <name>
  ```

  Reading it returns the current parameters and one `sink` line per
  endpoint.
* `/dev/audiostat` — the 64-byte little-endian `AudioStatRecord` at
  offset 0; the text status from offset 64.

## Commands

```text
audiomux serve [speed=48000] [channels=2] [bits=16] [sink=name:rtt_ms:drift_ppb[:hw_ms]]...
audiomux sim   [seconds=60] [tick_ms=10] [sink=...]...
audiomux stat  path=/dev/audiostat
audiomux play  <node-dir>... < input.raw
```

The sinks are deterministic simulations: `rtt_ms` and `drift_ppb` set the
path latency and crystal skew the PI loop must cancel. `serve` exports the
synthetic `/dev/audio*` namespace as a 9P2000 server on standard input and
output.

## 9P2000.aead `Tstream`/`Rstream` integration

The crate currently speaks classic 9P2000 through `r9-9p`: an open fid and
`Tread`/`Twrite` at byte offsets. The kernel's 9P2000.aead wire and stream
state machine already exist (`port/src/chan/msg.rs`,
`port/src/exportfs.rs`), but `r9-9p` does not export them to userland yet.
When it does, these are the pieces to change.

### What the transport provides

* `Tstream` (132) / `Rstream` (133) and a 20-byte `StreamParamBlock`:
  `stream_id[4] offset[8] count[4] flags[2] reserved[2]`.
* Flags `STREAM_OPEN_READ` (0x01), `STREAM_OPEN_WRITE` (0x02),
  `STREAM_DATA` (0x04), `STREAM_CREDIT` (0x08), `STREAM_FIN` (0x10).
* A byte credit window in `EXT_STREAM_PRIO` (`tier << 30 | credit`), plus
  `EXT_DEADLINE` (8-byte nanoseconds) and `EXT_OBINARY`.
* Lanes: `Control` for `audioctl`/`audiostat`, `BulkPage` for PCM and
  capture.

Two details of the landed implementation matter:

* `Rstream.chunk_seq` is the **committed byte offset**, not a packet
  counter. Use it as the audio stream cursor and detect loss by an
  `offset` jump.
* `count` is the unpadded payload length. BulkPage frame padding must never
  reach `PcmRing`; a chunk must carry a whole number of sample frames.

### Mapping

| Audio operation | Classic 9P2000 now | 9P2000.aead target |
|---|---|---|
| Open a client | `Topen /dev/audio` + local fid | allocate `stream_id`, `Tstream` with `STREAM_OPEN_WRITE`, `fid_handle` = qid path |
| PCM block | `Twrite offset count` | `Tstream` + `STREAM_DATA`; `offset` = byte cursor, `count` = unpadded bytes |
| Write reply | `Rwrite count` | `Rstream` with `chunk_seq` = committed offset and `EXT_STREAM_PRIO` credit |
| Backpressure | ring full → `PushOutcome::Overrun` | withhold credit; `STREAM_CREDIT` replenishes the window |
| Close | `Tclunk` | `Tstream` + `STREAM_FIN`, then clunk |
| Telemetry | `Tread /dev/audiostat` | `Control`-lane `Tread`; keep the 64-byte record |
| Capture | `Tread /dev/audio` (silence stub) | `STREAM_OPEN_READ` + `Rstream` data |

### Files to update

1. **`Cargo.toml` / transport** — add the userland aead API once `r9-9p`
   exposes `Tstream`/`Rstream`, `StreamParamBlock`, stream flags, credits and
   lane selection. Do not duplicate the wire constants: `port/src/chan/msg.rs`
   and `port/src/exportfs.rs` are the oracle. `main.rs serve` replaces
   `r9_9p::serve(Stdio)` with the aead `Tversion`/factotum bootstrap and
   negotiated msize; `play` replaces `<node>/audio` file writes with a
   mounted channel and `Tstream`.
2. **`vfs.rs`** — `AudioVfs` needs a stream entry point beside `Handler`:
   map `fid_handle` to the `/dev/audio` qid, key open clients by
   `stream_id`, handle `STREAM_OPEN_*`/`DATA`/`CREDIT`/`FIN`, and reject
   `count != data.len()` or partial frames. Credits are bytes: grant at most
   `PcmRing::free() * frame_bytes`, so a credit wait is not an overrun.
3. **`sync.rs`** — `AudioSink::write_pcm(&[u8])` loses offset, deadline and
   credit. Add `write_chunk(stream_id, offset, flags, deadline_ns, data)` and
   a capture read, keeping `write_pcm` as the local convenience. Replace the
   static `EndpointLatency.rtt_ns` with live session measurements; the lead
   formula, PI gains, Hermite resampler and emergency realign do not change.
   `dac_head_hw_ns` remains the clock source, read on the control lane.
4. **`stat.rs`** — keep the 64-byte v1 record's offsets untouched. Add text
   fields first (`streams`, `credit_bytes`, `chunks_lost`, `chunks_dup`,
   `last_chunk_seq`, `lane`); if the binary must carry them, bump `version`
   and `RECORD_LEN` rather than reinterpreting v1. `cumulative_overruns`
   should stop moving under normal credit-paced flow.
5. **`mixer.rs`** — summing, volume and saturation stay as they are. The
   per-stream ring capacity becomes the credit ceiling, and a stream that
   cannot be drained must not be granted credit.
6. **Tests** — add `tests/aead_stream.rs`: full open → data → credit → fin
   conversation; credit exhaustion and replenishment; `count`/payload
   mismatch; unaligned frame; offset gap and duplicate; capture read;
   BulkPage padding ignored; control/bulk lane separation; 256 KiB batch and
   msize limits; two concurrent streams; credit backpressure with zero
   jitter underruns. `port/tests/aead_semantics.rs` is the semantic oracle.

The mixer, resampler, lead-delay formula and the 64-byte record's existing
field offsets are independent of the transport and should not move.

## Build and test

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/audiomux/Cargo.toml
cargo clippy --manifest-path sys/src/libstd_r9/examples/audiomux/Cargo.toml --all-targets
cargo xtask std --arch x86-64 --program audiomux
cargo xtask std --arch aarch64 --program audiomux
```
