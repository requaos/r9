# WC-5/6 — kernel bulk stream review

**Proposal only. Owner review of `port/src` required before integration.** The [cumulative patch](WC5-SPARSE-kernel.diff) covers sparse pages and optional independent LZ4 blocks against `87fc6f5948bc0f96e1c3d6634e7b519cec91ed63` on `proposal/wc5-sparse`. SHA-256 `deebda410a0bf9954ac44bc7f7f28c2f9cec5d8a83e46ecf053c4963fed962a5`. It requires `ds::bulk` and `ds::bulk::lz4` from `feat/wc56-layout` at `7f274c21`. All 11 `port` blobs applied to an independent base index matched the ignored `target/wc5-review` prototype. No `ds` or userspace changes are in the diff.

## Activation and review boundaries

Both authenticated `chan::transport::Session`s start **off**. Configure each endpoint before use, including each replacement transport. For the mounted client, configure the session before `wrap_sealed`; for `ExportSession`, use `session_mut()`. Use one method on each side:

```rust
session.enable_sparse_bulk();                                    // WC-5
session.enable_lz4_bulk_for_non_sensitive_single_principal()?;    // WC-5 + WC-6
```

The second method returns `Result<(), ds::bulk::Error>` and allocates reusable scratch. Mode survives in-session rekey. The harness should call `seal_lane(MeshLane::BulkPage, ...)` with the ordinary logical body and extensions, and `receive_lane` or `open_lane(..., true)` on receive. Leave `Exts::bulk_layout` unset on send. `Verified::body()` borrows the verified object: raw bodies borrow the packet; expanded bodies own their storage. Header lengths and TLVs still describe the wire frame.

- There is no plaintext negotiation, auto-detection or production activation. An old peer rejects mandatory bit 6; an off session rejects layouts and a sparse-only session rejects any LZ4 flag. Bind support and policy to authenticated peer identity before rollout. Do not opt pooled links or streams carrying sensitive data into LZ4. Even independent blocks expose compressibility; both modes expose zero positions in clear authenticated TLVs.
- The LZ4 method is a **caller assertion** about the entire session. The transport cannot infer sensitivity. A token-bearing stream disables LZ4, and a compressed layout with a stream token is refused. Exportfs also disables LZ4 on principal changes with existing fids or a mismatched fid owner/principal. Production needs dedicated principal-scoped links, trustworthy file-class and sensitivity policy, and reauthorization on reconnect or ownership changes. Existing nonvolatile eligibility assumes absence of a volatile TLV on ordinary stream traffic. Exportfs rechecks the resolved VFS class before I/O.

## Wire and data path

1. `EXT_BULK_LAYOUT` is bit 6 (`0x0040`; known mandatory mask `0x007f`). Value: `version:u8=1`, flags `u8` (1 zero, 2 LZ4, exact OR), `chunks:u16`, `logical_len:u32`, then one `stored:u16` per chunk, little-endian. One to eight logical 4096-byte chunks, 1–32768 logical bytes. A full page is explicit zero (0), raw (4096), or independently compressed (1–4095). A short final chunk is raw at its exact length. Charge the entire 8-byte-aligned record (16/24/32 bytes); require strict savings. The shared LZ4 sender requires at least 64 bytes saved per compressed block.
2. Only nonvolatile client Tstream DATA writes (132) and server Rstream data replies (133) on BulkPage qualify. No layout for parameter-only reads, acknowledgements, OPEN/CREDIT/FIN, rekey, other opcodes or the pager. Preserve WC-4's **raw** batch capacity, window and scheduler limits. Check that both the original envelope without the layout and the actual wire frame fit `msize`. Non-beneficial inputs and packing allocation failure use exact raw data.
3. The 28/16-byte prefixes retain logical counts. `PAGE_ALIGNED` tracks logical data even if all lengths are zero. Ciphertext after the prefix is exactly the sum of stored lengths. Prefix counter 0; each retained block uses `1 + 64*i` for its logical index, independent of previous lengths. Header MAC precedes TLV parsing. Validate layout, lane, flags and wire bounds there; verify the complete payload MAC before decrypting, checking the prefix and expanding. Reject deferred opens for transformed frames. A failed checked open never commits replay state; reliable open closes and lossy open drops.
4. Expansion precedes stream decoding and access checks, so zero-only writes are **writes**, never reads or unchanged extents. The mounted reader matches transformed replies to a pending nonvolatile DATA read by tag, stream id and maximum count before recording credits or forwarding plaintext. Existing stream checks enforce logical credit, offsets, short commits and cursor rules. The Rread pager and its direct ingress remain on their original representation.

## Mounted host measurements

The deterministic `aead_loop::batching::sparse` tests use the real mount, sealed session pair, exportfs and a synthetic `SimpleVfs`. Each number is **one complete write run or one complete read run**; both directions measured the same total. Count actual Tstream + Rstream frames including OPEN, FIN, grants, layout padding and both MACs. Exclude bootstrap, attach/walk, rekey control, EOF probes and outer framing. These are byte counts, not timing results.

| Input | Logical bytes | msize | RPC pairs | Raw | Sparse | Sparse + LZ4 |
|---|---:|---:|---:|---:|---:|---:|
| All zero | 1,048,576 | 8,192 | 132 | 1,075,504 | 545,104 | — |
| All zero | 1,048,576 | 65,536 | 34 | 1,055,512 | 7,960 | — |
| Dense, no zero pages | 1,048,576 | 65,536 | 34 | 1,055,512 | 1,055,512 | — |
| Alternating zero/dense, 4095-byte zero tail | 1,048,575 | 65,536 | 34 | 1,055,511 | 532,247 | — |
| 12 mixed batches, rekey threshold 8 | 147,540 | 65,536 | 14 | 150,396 | 101,532 | 52,692 |

At 8192, each maximum batch leaves a short raw suffix even for zero input. At 65536, eight full zero pages cost a 32-byte record and no tail. The rekey case sends a zero page, a repeated `0x5a` page, a deterministic xorshift page and seven raw bytes ending in six zeros. It checks equal cursors and the same advertised windows across all modes: 65,536 on open, then 53,241, 40,946, 65,536 repeated four times, then zero on FIN.

## Reproduction and remaining work

### Combined verification (preferred)

The same 11-file patch was independently applied on `bc87c2c2` (shared `ds/`, r9term and IS-4 integration). All 11 destination blobs matched the original tested prototype. This base includes the shared zero-page comparison and rejects a raw all-zero page within a transformed layout. The ordinary exact-length path is unaffected. Use this base or a descendant containing the same codec, rather than copying individual files for integration.

The [cross-peer probe](WC56-PEERS.rs) ran 510 page patterns in both directions per mode, including zero-only writes, ordinary fallback, mixed pages, credit TLVs, and short tails. Each test compares the entire sealed kernel packet with r9term's packet, opens each peer's output and verifies the exact logical bytes. The host results include framing, but not time or packets on a real link.

| Mode | Cases | Raw / zero only / LZ4 only / both | Ordinary bytes | Encoded bytes |
|---|---:|---|---:|---:|
| Sparse | 1,020 | 16 / 1,004 / 0 / 0 | 29,481,314 | 14,823,714 |
| Sparse + independent LZ4 | 1,020 | 2 / 118 / 14 / 886 | 29,481,314 | 7,872,538 |

All 2,040 cases passed, plus 68/68 existing `wire_compact --check` cases, 1,539 DS/port/crypto tests (7 ignored), and both bare-metal `dev_exec` checks (`virt` AArch64, `q35` x86-64). In an isolated archive of `bc87c2c2`, apply this review patch, copy `WC56-PEERS.rs` to `tools/mig-verify/examples/wire_bulk_peers.rs`, and run:

```sh
cargo run --locked --offline --manifest-path tools/mig-verify/Cargo.toml --example wire_bulk_peers
cargo run --locked --offline --manifest-path tools/mig-verify/Cargo.toml --example wire_compact -- --check
cargo test --locked --offline -p ds -p port -p crypto --no-fail-fast
```

### Original kernel-only reproduction

From the proposal root, use a **fresh** ignored directory for an independent reproduction. Both copied codecs used here matched their Git blobs at `7f274c21`.

```sh
mkdir -p target/wc5-review/repro
git archive 87fc6f59 | tar -x -C target/wc5-review/repro
git archive 7f274c21 ds/src/bulk.rs ds/src/bulk/lz4.rs ds/src/lib.rs | tar -x -C target/wc5-review/repro
git apply --directory=target/wc5-review/repro .planning/desktop-milestone/WC5-SPARSE-kernel.diff
```

Run in the disposable copy with the pinned nightly, `CARGO_BUILD_JOBS=2` and `nice -n 15`:

```sh
cargo check --locked --offline -p port --lib
cargo test --locked --offline -p port --lib aead_loop::batching::sparse -- --nocapture
cargo test --locked --offline -p ds -p port -p crypto --no-fail-fast
```

Host results: `port` library check passed; **9/9 focused tests passed**; combined suites **1,519 passed, 0 failed, 7 ignored**. The latter run includes the two shared source modules, not the sibling tree's separate integration tests. Local logs: `target/wc5-review/wc56-{check,mounted,all}.log`.

The focused tests cover actual ciphertext counters including skipped and compressed blocks, explicit-zero overwrite over existing data, partial commit and resume, raw fallback, short tails, volatility, per-stream tokens, rekey and credit parity. Negative cases include missing opt-in, compressed input on a sparse-only session, invalid LZ4, malformed authenticated metadata/counts, MAC failure, data in an acknowledgement and replay. The TLV suite covers all 128 known masks.

Memory and scheduling: the shared sender keeps an 8192-byte dictionary and 4032-byte candidate on the heap per LZ4 session. Packing runs before the send-half lock and outside the mount queue and pending-read locks. The mounted writer still holds its writer token and outer client session lock; inline decode also runs under session ownership. Packed and expanded temporary vectors are batch-bounded, with a prefix insertion that can reallocate and shift the expanded body. The existing caller/VFS paths may copy again. No page-sized codec buffers are placed on the kernel stack. Measure allocator pressure, CPU and control-tail latency on real workloads before deployment. Live mount/rekey checks with the feature explicitly selected remain due after owner approval.
