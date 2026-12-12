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

## Build and test

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/audiomux/Cargo.toml
cargo clippy --manifest-path sys/src/libstd_r9/examples/audiomux/Cargo.toml --all-targets
cargo xtask std --arch x86-64 --program audiomux
cargo xtask std --arch aarch64 --program audiomux
```
