# WC-3 + WC-4 — combined kernel review

**Owner decision needed before integration.** [Cumulative patch](WC34-COMBINED-kernel.diff) against `b26ce00971d0d86725e0abf614be579c3379d136`, SHA-256 `c6423953064f03c461ce1a1d49ffe72ed203dfec2deb68d4ed29227a5a162de4`. Apply this patch **once**, not the two original patches as well. The review branch carries no applied source changes.

Inputs: `proposal/wc3-ingress` `62b7937a` and `proposal/wc4-batching` `719e5f3e`. Three overlapping hunks in `port/src/aead_loop.rs` required integration. Host source was assembled under ignored `target/wc34-review`; the generated patch was applied to an independent base index and all 13 blobs checked against the tested files.

## Receive and scheduling contract

- A sealed read registers the page count, final-tail permission, destination, completion identity and receive generation. The write half binds the exact request length, file alignment, volatility, tag and handle. The header must match this request. Check actual data bytes against `SealedReadDone::accepts` before choosing a receive buffer; a batch may cover a short final page, never a missing or short interior page.
- One-page request + vectored transport + private frame support: receive encrypted count, exact data and trailer separately, into one private frame for data. Authenticate the complete message, validate count and generation, and claim the same registration before publication. A late cancellation cannot satisfy a new request with the same tag. Review the new scoped frame alias on both architectures and private PFN cleanup on all error paths.
- Larger requests use the existing contiguous authenticated `stage_bulk` path. Only a final **one-page request** switches back to direct ingress. No assumption that the NIC scatters arbitrary batches or that a first-page buffer can hold a multi-page response. Ordinary byte reads and volatile operations remain byte-oriented. Current exec mappings use per-page pagers; they benefit from WC-3 but cannot share WC-4 batches across distinct pagers.
- Stream batching caps at 32 KiB, dropping to one page with queued Control/Metadata work. Actual ceilings account for available bytes, `msize`, opcode-specific headers, extensions, receiver credit and destination capacity. Acknowledged bytes determine progress, including short writes, partial-page resume and cache invalidation. Recheck scheduling and rekey between batches.
- The kernel treats the low 30 bits of `EXT_STREAM_PRIO` as the receiver's **current available window**, replacing the previous grant. RFC §4.5 still describes an increment. Recommend specifying replacement semantics to match the implementation and prevent double counting. Require the same convention at other stream endpoints before live cutover.

## Measured host results

With no TLVs a full 4096-byte staged reply used 4,180 → 0 temporary heap bytes and 4,096 → 0 extra staging copy bytes. A 4,095-byte tail used 8,275 → 0 temporary and 8,191 → 0 extra copy bytes. Both retain one destination page. This excludes NIC buffering, control bytes, shared bookkeeping, frame initialization and fault-time work.

For 1 MiB, each RPC includes one request and its response. OPEN, FIN and explicit credit exchanges are counted. The measurements exclude initial handshake and any final EOF probe.

| msize | Original write or page-at-a-time read | Old unrestricted read | Batched write or unrestricted read | Batched bytes, both directions |
|---:|---:|---:|---:|---:|
| 8,192 | 385 | 261 | 132 | 1,075,504 |
| 65,536 | 273 | 35 | 34 | 1,055,512 |

The 87.5% reduction at 65,536 is relative to 273 RPCs. The same large-read caller needs one fewer RPC than before. Sealed reads into a single multi-slot pager take 256 pairs at 8192 and 32 at 65536. These are mounted host measurements, not elapsed-time claims.

## Verification

- `cargo test --locked --offline -p ds -p port -p crypto --no-fail-fast`: **1,510 passed, 0 failed, 7 ignored**. Includes direct vs scalar paths, TCP scatter, fragmented reads, cancellation, replay, authentication failure, generation retirement, partial commit/resume, credits and mid-stream rekey.
- Combined tests explicitly enable vectored reads on a multi-slot pager. They check 256 direct page receives at 8 KiB, 32 contiguous eight-page RPCs at 64 KiB, and three three-page requests followed by a direct seven-byte tail at 16 KiB. Faulted data and zeroed slack must match the source.
- `cargo test --locked --offline --manifest-path sys/src/libstd_r9/examples/migd/Cargo.toml --lib`: 10 passed. `cargo run --locked --offline --manifest-path tools/mig-verify/Cargo.toml --example wire_compact -- --check`: 68/68, 239,476 bytes, zero padding and mismatches.
- `cargo check` passed for AArch64 `virt` and x86_64 `q35` with `dev_exec` and their respective bare-metal targets. `cargo clippy -p port --lib --tests` passed with warnings.

After approval: repeat the ARM64 quick pass and both two-node mount/rekey gates against the integrated changes, compare x64 CI, measure actual link traffic and control latency under bulk load, and assess the value of true multi-frame scatter separately.
