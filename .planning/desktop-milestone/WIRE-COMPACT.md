# WIRE-COMPACT — exact data on the wire, aligned storage at ingress

**Owner approved the design and WC-1/2 kernel diff 2026-12-17.** Integrated with userspace at `ca2c4f5e`. Adopted in [9P2000.aead §§6.2 and 9.1](../rfc-9p2000-aead.md). Supersedes Phase 4 D-09's data padding. Runs alongside [ID-SCALE](IDENTITY-SCALING.md). Baseline: `c39fc0da`.

## Contract

An authenticated packet carries exactly its useful data. The receiver chooses local alignment. A 4096-byte cipher chunk is independent of the transport segment, file offset and memory page size. The last chunk may be short. There is no trailing page pad, no implicit data inferred from trailing zeros and no fallback decoder that strips surplus bytes.

| Type | Prefix bytes | Count offset | No-data case |
|---|---:|---:|---|
| 117 Rread | 4 | 0 | Zero count, including EOF |
| 118 Twrite | 16 | 12 | Zero-byte write |
| 132 Tstream | 28 | 20 | Control or read request; a request may ask for a nonzero count |
| 133 Rstream | 16 | 12 | Empty acknowledgement or short read of zero bytes |

`HAS_PAYLOAD` refers to the whole body. `PAGE_ALIGNED` means the data is eligible for local page handling, not that it is already aligned. It is clear for volatile and data-free messages. Never select the cipher split, lane, cache policy or page destination solely from this bit. Parameters use counter 0; logical data chunk `i` starts at `1 + 64*i`. Retain two-stage authentication, TLV alignment, replay and generation rules. Traffic analysis below counts the 28-byte header and both MACs (16 and 32 bytes). It excludes outer routing, TCP/IP and link framing.

## Delivery sequence

| Step | Work and acceptance | State |
|---|---|---|
| WC-0 | Reconcile protocol layouts and pin unpadded lengths and cross-peer results. | RFC and host probe complete. |
| WC-1 | Remove padding at body construction, mount, export and stream boundaries. Agree on the four prefixes across kernel, cpusrv and r9term. Preserve `msize`, stream credits, read/write distinction and rekey transcript. | Userspace `85152689` and review diff `577d2355` integrated in `ca2c4f5e`. |
| WC-2 | Stage verified partial final pages with an explicit valid length. Never publish excess bytes. Test page faults, cancellation, rekey drain, exec and EOF on both arches. | Integrated. ARM64 two-node mount, exec, rekey and revoked-client gates passed. |
| WC-3 | Receive into bounded control, private page and MAC buffers; authenticate incrementally over exact wire order. Keep the contiguous fallback for transports without vectored reads. Measure allocations and copies, not just packet size. | Owner approved single-page scatter in combined diff `33071550`. |
| WC-4 | Batch adjacent pages up to the smallest of actual frame capacity, stream credit, destination space and lane scheduling budget. Preserve partial writes and resume cursor. | Owner approved bounded eight-page batching in combined diff `33071550`. |
| WC-5 | Explicit zero extents for bulk transfers; distinguish zeros from omitted/unchanged pages. | Integrated `5c41eff2`. Explicit sparse opt-in on both endpoints. |
| WC-6 | Independent `ds::lz4` full-page compression. Compare CPU, tail latency, memory and bytes, including metadata. | Integrated `5c41eff2`. Separate sparse + LZ4 opt-in. [Host measurements](WC6-LZ4.md); live measurements pending. |
| WC-7 | Run cross-peer harness against the integrated tree, serial QEMU and x64 CI. Verify real workload bytes, not just synthetic ratios. | [Verified](WC7-VERIFICATION.md): 2,040 opt-in and 68 raw host cases, live paired transfers and reconnect on an instrumented ARM64 kernel, default hosted ARM64 stream and x64 mesh/auth/SMP gates passed. |

WC-5/6 are optional extensions to the exact-length base codec. Do not infer zero pages from short reads, make a partial write zero the complement, or share a compression dictionary across principals.

## WC-5/6 integration — 2026-12-17

`ds::bulk::Layout` and the explicit `r9term-proto` `seal_bulk`/`open_bulk` interfaces are available. The ordinary `seal`/`open` paths continue to use raw frames. Both endpoints must agree on the layout before enabling it. Do not enable it on a session by inferring support from the first transformed packet. Both modes disclose zero positions; LZ4 additionally discloses compressibility. Only consider compression for dedicated non-sensitive single-principal streams. Volatile data stays raw. A token-bearing stream disables compression for the mux.

The authenticated layout uses mandatory bit 6 (`0x0040`), defined in [9P2000.aead §§4.5 and 6.2.1](../rfc-9p2000-aead.md). Only nonvolatile Tstream DATA writes and Rstream data replies on BulkPage qualify. Count and flow control use logical bytes; `Size` and authentication cover transmitted bytes. Both the raw and encoded frames must fit `msize`.

Owner approved the [combined review](WC5-SPARSE.md) at `61ad487e`. All 11 kernel files in `5c41eff2` match the [reviewed patch](WC5-SPARSE-kernel.diff). The [peer probe](../../tools/mig-verify/examples/wire_bulk_peers.rs) reproduced identical sealed bytes and logical data for all 2,040 kernel/r9term cases. Across 1,020 cases per mode: ordinary 29,481,314 bytes, sparse 14,823,714, sparse + LZ4 7,872,538. Also passed: 68/68 raw cases, 1,539 DS/port/crypto tests (7 ignored), and `dev_exec` checks on both architectures. Mounted host tests covered both opt-in modes through rekey.

The integrated tree passed `boot-r9-mesh-two-vm-stream-rekey-a64` on HVF with the **raw default**. Both peers reached generation 1 at threshold 8; B staged 45 pages, faulted at `0x10000` and ran the remote executable. Captures: `target/gates/wc56-25afd84f/rekey/`. [WC-7](WC7-VERIFICATION.md) subsequently exercised all modes on a dedicated test link. Production selection remains opt-in; no boot-time activation is integrated.

## Ingress and sizing

1. Read the fixed header, bound `Size` and `ext_len`, then consume TLVs and the header MAC into control storage. Verify before allocating data pages. A pending pager read must match the authenticated request context, not just the opcode. Normal byte reads remain normal byte reads.
2. Compute `data_bytes = Size - (76 + ext_len + prefix)` with checked arithmetic for these nonempty bodies. For aligned pager requests, reserve `ceil(data_bytes / 4096)` private frames, with no frame at zero. Limit each receive slice to the remaining wire bytes. For unaligned offsets use the byte path unless destination and cipher offsets are both represented. Process short transport reads across vector boundaries; never treat an individual TCP read as a message boundary.
3. Authenticate the prefix and ciphertext in wire order and check the operation's true count and range before exposing any page. On failure, cancellation or generation change, release all unpublished storage. Zero-fill only the **plaintext** complement of an eligible new page. Preserve existing destination bytes on partial writes. Missing ciphertext is never synthesized. A short transfer must not advance the stream cursor past committed bytes.
4. With no TLVs, `msize=8192` fits 8112 Rread data bytes or 8100 Twrite bytes. A 4097-byte Rread now fits in 4177 bytes, versus 8272 padded. At `msize=65536` a 16-byte Rstream prefix plus 8-byte credit TLV leaves 65436 data bytes: **15** whole pages, not 16. Bound a batch by the actual TLVs and leave small interactive traffic schedulable.
5. ID-SCALE's variable credential handoff and factotum RPC segmentation are separate from data-body formatting. Do not add page rounding to those fragments. An outer message that exceeds `msize` still needs segmentation; no amount of local alignment makes it fit.

## Reproducing the baseline

Run at the repository root:

```sh
cargo run --locked --manifest-path tools/mig-verify/Cargo.toml --example wire_compact
cargo run --locked --manifest-path tools/mig-verify/Cargo.toml --example wire_compact -- --check
cargo run --locked --manifest-path tools/mig-verify/Cargo.toml --example wire_bulk -- target/images/aarch64/desktop-evidence.paq
```

[`wire_compact`](../../tools/mig-verify/examples/wire_compact.rs) compares the kernel's ordinary body encoder with the exact data length, then sends exact bodies through both peers in each operation's direction. It checks identical sealed bytes and both cross-opens, with synthetic session inputs, no optional TLVs and real trailing zeros. The strict gate requires **zero padded outputs and zero parity failures**. At `c39fc0da` plus the probe, strict mode returned 1 as expected: 52/68 padded, 33/68 inconsistent (17 Tstream and 16 Rstream), 383,088 encoded bytes vs 239,476 exact. The 143,612 bytes saved are for this boundary-heavy sample only. Volatile paths already skipping the padding and full-page traffic do not see these savings.

[`wire_bulk`](../../tools/mig-verify/examples/wire_bulk.rs) models **reply bytes**, using a 100-byte Rstream envelope with one credit TLV. It compares exact single pages to 15-page batches. The experimental batch models charge four bytes for logical length and two per chunk for stored length, then select raw if smaller. They leave short final chunks raw. Every selected LZ4 block is decompressed and checked against the input. These are size estimates, not transmission or latency measurements.

| Input | Useful | Single | Packed | Skip zeros | Skip zeros + LZ4 |
|---|---:|---:|---:|---:|---:|
| 1 MiB zeros | 1,048,576 | 1,074,176 | 1,050,376 | 2,384 | 2,384 |
| 1 MiB pseudo-random | 1,048,576 | 1,074,176 | 1,050,376 | 1,050,376 | 1,050,376 |
| 50% zeros, 25% repeated, 25% pseudo-random, short tail | 1,048,575 | 1,074,175 | 1,050,375 | 526,665 | 266,185 |
| qp7 desktop evidence PAQ (`536270ef2abe…`) | 22,225,677 | 22,768,377 | 22,261,877 | 22,261,877 | 22,258,415 |

On this PAQ, batching alone saves 506,500 bytes; adding compression saves just 3,462 more. Prioritize eliminating the pad and reducing per-page round trips. Use workload-specific evidence before enabling additional transforms.

## Combined review — 2026-12-17

`proposal/wire-compact` at `577d2355` contains the [review note](WIRE-COMPACT-kernel.md) and [16-file patch](WIRE-COMPACT-kernel.diff), including the two full-page `migd` constructors exposed by the combined build. SHA-256 `b0f6989b5117fca851c901a3ac433420274f38120f0dac8ac6bc31fc29e44ddc`. All 16 applied files matched the tested scratch sources byte for byte.

| Host configuration | Padded outputs | Peer mismatches | Encoded bytes |
|---|---:|---:|---:|
| Original | 52 | 33 | 383,088 |
| New userspace only | 52 | 16 | 383,088 |
| Paired kernel and userspace | 0 | 0 | 239,476 |

Exact-byte cross-opens and identical sealed frames passed 68/68. Review `cargo test -p ds -p port -p crypto` passed 1,489, 7 ignored; `migd --lib` passed 10. Userspace suites on `85152689` passed 130. Both architectures cross-checked with `dev_exec`. After integration with FIFO QLock, `58979d2b` passed the strict probe again, 1,494 host tests (7 ignored), 10 migd tests, four Clippy configurations and ARM64 quick and SMP gates. The SMP capture confirms `aeadloop: active` with `9P2000.aead`, 8 × 4096 reads and concurrent read/clunk and exec churn. This does not measure a live two-node link. A mount too small to fit one required image page cannot stage it as a single ticket yet.

## Two-node evidence and next review — 2026-12-17

- At `b26ce009`, `boot-r9-mesh-two-vm-stream-a64` and its `-crl-a64` variant passed on HVF. The positive client staged 45 pages, faulted at `0x10000` and ran the remote executable; the revoked client did not mount. Logs: `target/gates/wc-mesh-b26ce009/{mount,crl}/`.
- The first rekey run stopped before boot: Tcl `eval spawn` separated `debug=proc` from the rest of `-append`. `cc0dc032` preserves argv boundaries in both drivers. `boot-r9-mesh-two-vm-stream-rekey-a64` then passed with `mesh_rekey_after=8`. Both node logs report generation 1; B staged 45 pages, switched generation, faulted and ran the remote executable, then completed `ringtest`. Logs: `target/gates/wc-mesh-cc0dc032/rekey/`.
- Those live runs cover WC-1/2. The owner approved WC-3/4 on `proposal/wc34-combined` at `33071550`. The cumulative 13-file diff (SHA-256 `c6423953064f03c461ce1a1d49ffe72ed203dfec2deb68d4ed29227a5a162de4`) supersedes separate application of the two prototypes. Host tests passed 1,510 (7 ignored), migd 10, strict cross-peer 68/68. One-page reads can receive directly; multi-page batches use authenticated contiguous staging.

## WC-3/4 live verification — `84b24dc4`

The integrated kernel `cf2cdf82` plus the stream-credit RFC update ran nine serial ARM64 gates, 11:39:30–12:27:42 EST on 2026-12-17. All nine passed. Local evidence: `target/gates/wc34-84b24dc4/summary.txt`, driver logs and per-gate captures.

- Smoke, tier1 HVF and TCG, network, CPU and SMP stress passed. SMP confirmed the AEAD loopback path.
- Two-node stream mount: 45 executable pages staged, page fault at `0x10000`, remote program ran. The rekey case repeated this sequence with threshold 8 and generation 1 on both nodes before the fault. The revoked-client case produced `NEG-OK`.
- These gates exercise live correctness. The copy and RPC counts in [the combined review](WC34-COMBINED.md) are host measurements; live latency and byte counts remain open. The first hosted TCG stream mount on this revision failed before A announced; local HVF success does not establish its cause.

## Node A startup investigation — 2026-12-17

The hosted ARM64 TCG [stream mount](https://github.com/requaos/r9/actions/runs/50103659494) (`84b24dc4`) and [stream rekey](https://github.com/requaos/r9/actions/runs/50112996418) (`fb5017a9`) both passed on same-revision retries. Their first attempts failed 300.856 s and 300.892 s after the L2 driver started. Both hit the wrapper's **total startup** deadline before B launched. The two revisions had identical Node A drivers. Neither failed job retained the last Expect stage, so the exact cause is unresolved.

In two of three local TCG baselines the guest echoed the first two feed chunks without a prompt between them. The `F-OK` check left its prompt unread, allowing the first chunk's wait to consume it. All three runs still announced. The driver now consumes each startup prompt, waits for factotum instead of sleeping, checks command success and verifies A's address in `/net/ipselftab` before export. The kernel waits for an Ethernet bind before announcing (`port/src/mesh.rs`, `export`).

All three revised TCG starts showed a prompt between chunks. A deliberately missing `hipconfig` failed at `net` in 15.2 s without signalling readiness. Full local TCG mount and rekey passed with A announcing in 16.264 s and 16.334 s; both ran the remote executable and the rekey reached generation 1 on both nodes. Captures: `target/gates/node-a-pacing/{mount,rekey}/`. The 300 s budget remains. On a recurrence, check the last `waiting for` entry in the CI log (`node-a.stages` locally); only driver labels and elapsed times are relayed, never the guest feed.
