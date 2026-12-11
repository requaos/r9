# Plan 06-06 — `exportfs`, the AEAD bootstrap drivers, callback demux & `Session::poll` (`DIST-15` Part A): summary

**Status (2026-12-10).**  Part A is executed on the owner's
`aarch64-darwin` host from `main` at `1f13e125`.  `DIST-15` stays open:
the TCP/mesh `devmnt` negotiation legs and the real `#M` listener
adapter are the 06-08 harness's half.

## Commits

1. **`e36e6ef7`** — *docs(phase-06): plan 06-06's RED pin — `exportfs` and
   the bootstrap drivers are absent on `1f13e125`*
   `06-06-RED.log`: `aead_exportfs` fails with `unresolved import
   port::exportfs` and no `ClientBootstrapDriver`/`FactotumRpcChan`/
   `MntAuthError` in `devmnt`.
2. **`62471636`** — *feat(port): exportfs, the aead bootstrap drivers,
   callback demux and the session poll hook*
3. **`2162d3db`** — *test(xtask): run aead_exportfs in test-9p*

## What landed

- `port/src/exportfs.rs` (`#![forbid(unsafe_code)]`):
  `ServerBootstrapDriver` answers `Tversion` with
  `msize[4] version[] epoch[2]` (D-05), absorbs every cleartext frame
  whole into the bootstrap transcript (`H_0`), completes the exchange
  through `FactotumRpcChan`, and returns a sealed `ExportSession` with a
  `DialectDecision` (`NativeAead` or `DelegateLegacyGateway` for 06-07).
  `ExportSession` opens sealed packets, dispatches the base 9P set over
  an `ExportVfs`, and seals replies; `verify_active_cap_entry` is the
  O(1) Roaring CRL serial/principal check.  `SimpleVfs` is the in-memory
  pin tree, and `ConnectionListener`/`serve_connection` are the
  listener seam the 06-08 TCP/`#M` adapter fills.
- `port/src/devmnt.rs`: `ClientBootstrapDriver` (the `Rversion`
  `epoch[2]` tail is optional and defaults to 0), the
  `FactotumRpcChan`/`MntAuthError` seam, `DEV_IP` accepted by
  `fversion`, a `0x8000..=0xFFFE` callback queue that never drops a
  server push as an unexpected tag, and `register_session_poller`/
  `poll_sessions`.
- Both arch ticks call `port::devmnt::poll_sessions` (non-allocating,
  IRQ-safe).
- `port/tests/aead_exportfs.rs` (5 pins) and its `test-9p` leg.

## Verification

| Check | Result |
|---|---|
| `cargo xtask test-9p` | 24 legs / 346 tests — twice |
| `cargo xtask test` | 1,957 passed, 0 failed, 4 ignored — twice |
| `cargo xtask check` / `clippy` | rc=0 — twice (both clippy arch legs rc=0) |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| `boot-r9-smoke` | ALL STAGES PASS |
| `boot-r9-std-a64` | ALL STAGES PASS, `factotumtest: PASS 12 checks` |

## Deviations and notes

- The TCP/mesh `devmnt` negotiation and the in-kernel `#M` TCP listener
  adapter were deferred to 06-08: `ConnectionListener`/`serve_connection`
  are the seam, and `port/src/aead_loop.rs` remains the gate-only
  loopback `#M` root.  The 06-07 interop gate therefore exercises the
  guest's TCP/9P path through the Harvey `hexportfs` binary and the
  in-guest `RFNOLEGACY` probe; the gateway's own wire path is host-pinned.
  The listener lands in 06-08 and is shown in Owner Stop 1's cumulative
  `port/src` diff.
- `devmnt`'s callback queue is drained by `Mnt::take_callback`; no
  consumer exists until the lease/re-key plans (06-09/06-10).
- `Session::poll` is registered through plain `fn(u64)` pointers so the
  tick path allocates nothing and holds no lock across I/O.
