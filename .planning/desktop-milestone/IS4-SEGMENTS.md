# IS-4 — segmented identity transport

Host transport implementation against [IDENTITY-WIRE §§5, 8](IDENTITY-WIRE.md) and
[WIRE-COMPACT](WIRE-COMPACT.md), based on `b26ce009`. The network entry points
are opt-in. No v2 verifier, group policy, credential generation or cutover is
implied by a successful framing test.

## Interfaces

- `sys/src/lib/r9-identity-transport` is `no_std + alloc`, with no external
  dependencies. `Kind` bounds certified Msg1 (448–131744), Msg2 (240–65744),
  client result (80) and responder result (560–197360). `Body` keeps its kind
  and wipes its buffer on drop. `Framed::push` takes a byte offset including
  the u32 prefix; `fragment` produces the matching slice. `Parts::push` and
  `Part::encode` operate on complete RPC records. An error or completion
  consumes the receiver. Drop it to cancel. `server_done` returns borrowed
  shared, grant and credential sections, checking their outer framing and
  matching the shared and grant tokens. Inner contents belong to the verifier.
- `meshsession::segmented::Exchange::new(stream, deadline, cancelled)` takes a
  stream by value (or a mutable borrow). `auth_client` / `auth_server` start
  **after Rauth** with the selected fid, negotiated `msize` and the existing
  `Blake3` transcript. They hash every plain 9P request and reply. The write
  capacity is `msize - 23`; read capacity is `msize - 11`, also bounded by
  the request and remaining data. `msize < 24` fails. One outstanding call,
  tags checked, offsets advance by acknowledged bytes. No cipher framing,
  padding, inferred trailing zeros or `msize` increase.
- `Exchange::raw_client` / `raw_server` cover the whole raw exchange, returning
  the transcript hash. Only `r9mesh3\0`, two existing u16 strings, u32 Msg1,
  then zero status and u32 Msg2, or one and a u16 reason. Server callbacks
  check names, verify the complete input and apply policy **before** returning
  `(msg2, private_result)`. Neither server adapter returns that result until
  the final write and flush succeed. Close the stream and discard the
  transcript on any error, including clunk, flush, truncation or timeout.
- `meshsession::segmented::{file_rpc,fid_rpc}` adapt a mounted RPC file with
  its actual I/O limit or an open `r9_9p::client::Client` fid with the msize
  returned by `version` and its iounit (0 means unspecified). The latter observes r9-9p's `msize - 24`
  file-server limit. One atomic write and one read per RPC, minimum read 64,
  requests below 4096. `Rpc::new(call, limit)` also works with a login
  `FactotumIo` closure. `client(params)` returns `(pending, msg1)`;
  `server(params, &msg1)` returns `(msg2, server_done)`;
  `pending.finish(&msg2)` returns the client result. Each owns one conversation.

## Factotum boundary

`FactotumFs::with_segment_start` installs a `rpc::SegmentStart` function. It
receives the core context, fid user, explicit `SegmentRole` and parameters.
Return `Protocol::Client { msg1, finish }` or `Protocol::Server(finish)`.
The one-shot finish callback gets the complete peer bytes and must return a
verified client result or `(msg2, verified_server_result)`. Both outputs are
checked before the first reply part. `rpc::local_segments` runs the same
write/read path over a private `FsState`. The default server has no callback
and refuses the new entry point.

The local selector `start2 proto=noise_ik role=client|server <params>` is
explicit so an old server cannot silently ignore a new attribute. It is a
local adapter convention, not a negotiated network version. Start and each
accepted `part ` request return exactly `ok`; `read` returns exactly one
`ok part ` record. Both prefixes precede `total:u32le | offset:u32le | data`.
Payload is 1–4000 bytes, reduced by the 13/16-byte RPC headers as necessary.
The phase determines the type: client reads Msg1, sends Msg2 and reads done;
server receives Msg1, emits Msg2 and then done. Each message starts at zero.
No textual `write`, `done`, second start or legacy retry. Only the last done
part establishes the fid. Protocol errors, `abort` (a failing RPC), explicit
`FsState::abort_segments` and clunk discard buffered state. Use a fresh fid
afterwards.

The fid has a 60-second absolute deadline checked on RPC activity. Idle
storage is freed on the next operation or clunk; the synchronous 9P server
has no timer sweep. The stream wrapper checks cancellation and deadline
between underlying I/O calls. Set transport timeouts or interrupt/close a
blocked descriptor externally. Wrap file or 9P client I/O similarly; clunk
borrowed RPC fids on failure. These are per-conversation bounds, not a global
open-fid quota or cryptographic replay protection.

## Host evidence and integration

Synthetic host tests drive **three socket pairs**: two actual factotum 9P
servers with synthetic finish callbacks, and a plain auth fid. Negotiated 128, 257 and
8192 `msize` carry 131744, 65744, 197360 and 80 bytes intact. With full RPC
capacity the first three require 33, 17 and 50 parts. Raw socket tests check
the hash against independently assembled bytes. Other cases cover split
headers, short reads/writes and acknowledgements, malformed totals, offsets,
tags, replay, wrong phases, cancellation, expiration, truncation, clunk,
invalid result and token mismatch. No real credentials or boots.

Run `cargo test --offline --locked --manifest-path <dir>/Cargo.toml` and
`cargo clippy --offline --locked --all-targets --manifest-path <dir>/Cargo.toml`
for the shared crate and `sys/src/libstd_r9/examples/{factotum,meshsession}`.
The shared crate and meshsession also pass `-D warnings`; factotum has
existing host cfg, enum-size, arithmetic and test lints.

The `meshsession` manifest and lock include the new path dependency.
Refresh `auxtools`, `cpusrv`, `enroll` and `nettools` lockfiles at integration.
Factotum imports the same `segments.rs` by path to avoid overlapping its
manifest work. When consolidating dependencies, replace that module with
`pub use r9_identity_transport as segments` and refresh factotum consumers
(also `crlsync`, `factotumtest`, `fbcons`). The source import currently gives
factotum distinct Rust types; the RPC bytes are the interop boundary.

Still needed for cutover: wire the real variable-length Noise verifier and
policy into the callbacks; switch login and peer/live-check consumers;
coordinate version/auth setup, kernel bootstrap and other clients. Existing
network and login defaults are not routed through these adapters.
