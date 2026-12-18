# WC-6 — independent LZ4 pages (host experiment, 2026-12-17)

**Keep compression opt-in.** The desktop PAQ saved **3,216 bytes (0.014%)** beyond WC-5 for about **2.67 ms** more host codec time per pass. The mixed input saved another **260,480 bytes**, and records with many zero fields benefited even though none of their pages was entirely zero. Random bytes cost an extra compression attempt on every page and saved nothing. These results support selecting known compressible workloads, not enabling LZ4 for general traffic.

## Contract

[`ds::bulk::lz4`](../../ds/src/bulk/lz4.rs) is a standalone experiment. Only call it after negotiating the layout and explicitly selecting non-sensitive, single-principal data. Lengths reveal compressibility even with fresh dictionaries. Never combine secrets and attacker-controlled bytes. There is no default selection or production call site.

- `Scratch::new() -> Result<Scratch, bulk::Error>` fallibly reserves 8,192 bytes for the dictionary and 4,032 for one candidate block, both on the heap. `ds::lz4::compress_4k` resets the dictionary on each page. Scratch contents are cleared after each encoding attempt, including errors. These ordinary writes prevent reuse of state; they are not a secure-erasure primitive.
- `scratch.pack(data) -> Result<Option<(Layout, Vec<u8>)>, bulk::Error>` takes 1–32,768 bytes. `None` means send the original data without the layout. Zero full pages use length 0. Other full pages must save at least 64 bytes each to justify LZ4 here, more than the largest 32-byte layout TLV. Raw runs and the exact short tail are copied in order. `Layout::new` enforces strict savings after metadata. No stored buffer is allocated for raw fallback or an all-zero full-page batch. Otherwise the first emitted bytes reserve for a worst-case raw remainder, at most 32,704 bytes requested in total.
- `expand(&layout, stored) -> Result<Vec<u8>, bulk::Error>` is for **authenticated and decrypted** data after checking the request, logical count and range. It rejects a stored-size mismatch before allocation. The validated layout bounds one private output to 32,768 bytes and at most eight independent `ds::lz4::decompress_4k` calls. Full zero pages require an explicit zero marker; short chunks are always raw. The decoder accepts peer blocks of 1–4,095 bytes subject to layout savings and exact reconstruction, without requiring the sender's 64-byte threshold or recompressing to compare bitstreams. A bad block discards the whole output.

## Measured sizes

Each logical batch holds at most eight 4,096-byte pages. Charge 100 bytes per Rstream reply (28 header + 16 and 32 MACs + 16 prefix + 8 credit TLV), plus stored bytes and, only when selected, `round_up_8(4 + layout.value_len())` for `EXT_BULK_LAYOUT`. Counts exclude outer framing. This differs from the earlier [15-page estimate](WIRE-COMPACT.md) in both batch and metadata size.

| Input | Useful bytes | Exact | WC-5 sparse | WC-6 sparse + LZ4 | WC-6 TLV bytes included | Selected / batches | Peak WC-6 stored Vec capacity (B) |
|---|---:|---:|---:|---:|---:|---:|---:|
| Zeros | 1,048,576 | 1,051,776 | 4,224 | 4,224 | 1,024 | 32/32 | 0 |
| Pseudo-random | 1,048,576 | 1,051,776 | 1,051,776 | 1,051,776 | 0 | 0/32 | 0 |
| 64-byte records: 8 random, 56 zero | 1,048,576 | 1,051,776 | 1,051,776 | 201,464 | 1,024 | 32/32 | 29,456 |
| Mixed + short tail | 1,048,575 | 1,051,775 | 528,511 | 268,031 | 1,024 | 32/32 | 20,506 |
| Desktop PAQ | 22,240,637 | 22,308,537 | 22,308,537 | 22,305,321 | 1,528 | 48/679 | 32,699 |

Mixed repeats two zero pages, a constant nonzero page and a pseudo-random page, minus the last byte. The optional PAQ was read from `target/images/aarch64/desktop-evidence.paq`, SHA-256 `28e026553a4f4a84a1f882064a3edbf94302d0b5e5aeb944cd7516d7f4a6c0d7`. It differs from the earlier PAQ in WIRE-COMPACT.

## Cost on Apple M5 Max, release build

The table below records the initial implementation. After the shared zero-page comparison replaced the sparse byte loop, a repeat of the same 64-pass benchmark gave identical wire sizes. Sparse packing plus expansion fell to 50,732 ns/pass for zeros and 41,517 ns/pass for mixed input. The PAQ measured 17,555 ns/pass sparse vs 2,208,707 ns/pass with LZ4. Timing varies with host load; the recommendation is unchanged.

One warmup and 64 timed passes per mode, single thread, nice 15. Times below are `Instant` elapsed nanoseconds. Per-pass means sum pack time for **every** batch and expand time for **selected** batches only. Per-batch columns give p50/p95/p99. A dash means no expansion; a zero sample was below clock resolution. Round-trip comparisons run outside timing on every selected batch. Timings include result allocation, exclude drops, scratch creation, TLV serialization/parsing, I/O, AEAD and transport. The complete example including both modes, input generation, verification and timing overhead used 0.30 s user and 0.00 s system CPU (`/usr/bin/time -lp`). These are host measurements, not kernel or link latency.

| Input | WC-5 ns/pass | WC-6 ns/pass | WC-5 pack ns | WC-5 expand ns | WC-6 pack ns | WC-6 expand ns |
|---|---:|---:|---:|---:|---:|---:|
| Zeros | 560,364 | 42,666 | 16708/17875/29500 | 292/542/1167 | 875/1125/1292 | 334/542/625 |
| Pseudo-random | 624 | 117,988 | 0/42/42 | — | 3250/4792/6542 | — |
| Records | 637 | 597,364 | 0/42/42 | — | 12834/19708/30791 | 4292/5209/13458 |
| Mixed + short tail | 299,375 | 267,699 | 8750/9292/16375 | 334/542/791 | 4125/5042/5958 | 3792/4417/9875 |
| Desktop PAQ | 15,907 | 2,688,371 | 41/42/83 | — | 3500/4958/8334 | 1375/1750/2583 |

WC-5 here uses `Layout::sparse` followed by `pack_sparse`, which checks omitted pages again. WC-6 compares against a static zero page in one pass. The cheaper zero-heavy results reflect that implementation difference; no LZ4 runs on zeros.

## Reproduce

From the integrated tree with the shared WC-5/6 `Layout` and module exports:

```sh
cargo test --locked --offline -p ds --test bulk_lz4
cargo clippy --locked --offline -p ds --test bulk_lz4 --example bulk_lz4 -- -D warnings
cargo build --locked --offline --release -p ds --example bulk_lz4
nice -n 15 /usr/bin/time -lp target/release/examples/bulk_lz4 target/images/aarch64/desktop-evidence.paq
```

Omit the file argument to run only the deterministic synthetic cases. The [tests](../../ds/tests/bulk_lz4.rs) cover raw fallback, threshold edges, zero markers, short tails, mixed runs, independent page bytes, malformed blocks and the full range of compressed lengths at maximum logical output.
