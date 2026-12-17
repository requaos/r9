# WIRE-COMPACT WC-1/2 — kernel review

**Proposal only.** Review `WIRE-COMPACT-kernel.diff` (especially `port/src/`) before integration. The cumulative patch targets `c39fc0da68aeaf19bf317911db802fb2fdb4ebe7` on `proposal/wire-compact`. The branch contains only the review artifacts. The tested source is a `git archive HEAD` extraction under `/Users/neilskinner/code/r9/.worktrees/wire-compact-kernel/target/wc-review`.

## WC-1: packet and I/O paths

| Type | Prefix | Count offset | Tail |
| --- | ---: | ---: | --- |
| Rread 117 | 4 | 0 | count bytes |
| Twrite 118 | 16 | 12 | count bytes |
| Tstream 132 | 28 | 20 | count bytes for a write; no bytes for a read request or control |
| Rstream 133 | 16 | 12 | count bytes |

- `chan/msg` uses exact consumption, including zeros at the end of real data. A data-bearing packet costs 28 header + padded TLVs + 16 header MAC + prefix + data + 32 payload MAC. A prefix alone is still a payload. Parameters start at counter 0, data chunk `i` at `1 + 64*i`, including volatile data. No legacy padded-data decoder. Plain auth and sealed rekey exchange frames now use the same exact-count codec; the standard rekey transcript stays unpadded.
- `chan/wire` and `chan/transport` enforce the authenticated layout flag against opcode, body length and parsed volatility. `PAGE_ALIGNED` means a nonempty nonvolatile data tail, irrespective of physical alignment, offset or lane. Both MACs and replay checks still precede use of ciphertext. Only deferred BulkPage opens qualify for staging.
- `aead_loop`, `devmnt` and `exportfs` remove adapter padding and duplicate volatile encoders. Aligned, page-sized-or-larger `Tread` requests get nonempty nonvolatile `Rread` on BulkPage even for a short result. Small/unaligned reads, EOF and volatile reads use Control. Streams remain on BulkPage. The ordinary reader and rekey pump share reply opening. For ambiguous inline `Rread`s a noncommitting BulkPage header probe selects the lane; this can add a header check but never retries payload decryption. Only an explicit pending sealed read stages a page.
- `msize` includes envelope, prefix and applicable TLVs. The ordinary channel RPC cap retains its pipe ceiling; sealed channel I/O also reserves the larger volatile write overhead. Direct sealed writes reject oversize before sealing. Stream chunks fit the negotiated budget, including credit/volatility records. A rebind must match the mount's fixed `msize`.

## WC-2: local frames and image bounds

- `pager_bridge` verifies that the supplied ciphertext matches the verified body and decrypts just the prefix to check count before allocating or publishing tickets. Full chunks go straight to the frame sink. Only a short chunk needs a zeroed local 4 KiB bounce buffer. `ds/aead_pager` publishes `valid_len` (1–4096) with the ticket under the slot sequence; the extra atomic can increase per-slot storage. The pager's atomic claim refuses resident or decrypting frames and returns the replaced sealed PFN for release. Fault and retiring-generation drain decrypt only the valid prefix and clear the remainder before the architecture commits a whole page.
- x86_64 and AArch64 still require `PageRead::file_page()` for Exec/Rodata and an aligned request. A one-page fetch may include bytes past the segment: the ticket and eager-file hole cover only the required prefix. Later file bytes are read normally. A short result is not a file-length hint. Missing required image bytes, short interior pages and oversize staged replies fail rather than silently supplying zeros or skipping data. Quiet exec reads continue across positive short replies. A mount too small to return a required full image page cannot stage it as one ticket; there is no multi-packet assembly or wire fallback.

## Verification

| Check | Result | Scratch log |
| --- | --- | --- |
| DS and port host suites | **1,360 passed, 0 failed, 7 ignored** (DS 152 passed, port 1,208 passed) | `full.log` |
| x86_64 `q35` with `dev_exec` | Passed | `x86.log` |
| AArch64 `virt` with `dev_exec` | Passed, six unused register-helper warnings | `arm.log` |
| `git apply --check --whitespace=error .planning/desktop-milestone/WIRE-COMPACT-kernel.diff` against the clean base | Passed, 15 source/test files | worktree root |

Patch SHA-256: `bad39bd771c42e74c73f1958137736969a8e7404d78debb54f698850cd383957`.

Run from the scratch root with `PATH=/nix/store/xdba9fkgy07iclisp1cdrf1bwqss81r3-rust-default-1.95.0-nightly-2026-01-30/bin:$PATH` and `CARGO_BUILD_JOBS=3`. The two cross checks use separate explicit targets because the pinned Cargo feature resolver panicked on a combined implicit-target invocation.

```sh
cargo test --locked --offline -p ds -p port --no-fail-fast
RUSTFLAGS='--cfg platform="q35" --cfg dev_exec' cargo check --locked --offline -p x86_64 --target x86_64-unknown-none
RUSTFLAGS='--cfg platform="virt" --cfg dev_exec' cargo check --locked --offline -p aarch64 --target aarch64-unknown-none
```

Coverage includes exact lengths 0/1/4095/4096/4097, old zero padding and malformed counts, independent Tstream counters, unaligned ordinary reads and staging rejection, volatile and nonvolatile stream tails, 512-byte `msize`, authenticated malformed prefixes, fault and rekey drain with poisoned frame slack, mapped-frame ownership and adjacent segment data. The tests keep independent full-page, MAC, TLV and rekey transcript checks.

## Remaining checks

Owner review precedes any application to live source. The milestone owner coordinates userspace interoperability (including handshake, lane policy, volatility and rekey), measurements and subsequent runtime validation. No userspace edits, guest boots or QEMU runs in this proposal.
