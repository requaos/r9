# Orange Pi 5 Pro native SmolLM3/Rocket execution state

**Updated:** 2026-12-24
**Branch:** `main`
**Status:** N0 complete on host; N1–N5 pending. Remaining work runs on the
Orange Pi 5 Pro Linux agent venue.

## Integrated N0 state

N0 is merged into local `main` (fast-forwarded from the three N0 workstream
branches; no merge conflicts). The fifteen N0 commits are `a6868d54` through
`949ce880`; the three workstream commits are:

- Model/CPU semantics: `b684bcd3`, `68745fb6`, `f2c63415`
- Rocket/physical NPU: `5b509d74`, `720c0e4b`
- Artifact packaging: `f1d350d3`, `5f18456e`, `dc59981d`, `15e9b980`,
  `d2f9de66`, `3917e204`, `88f312a9`
- Lead docs/deps: `a6868d54`, `9c0d41c8`, `949ce880`

Landed behavior:

- `#G/npu` tracks cumulative model load bytes; submits with unmapped tensors
  fail with `devnpu: tensor is not mapped`; partial models stay `empty`.
- `RocketNpu` accepts only compiled `R9RKTIMG` v1 register images with explicit
  `(word_index, tensor_id)` fixups, rejects `R9NPUOP1` operation descriptors,
  loads images cumulatively in 64-bit-word chunks, and links logical tensor ids
  to mapped IOVAs in the command value field during `submit_inner`.
- `RknnBackend` maps resident/scratch tensors before submit and counts CPU-oracle
  fallbacks. Host integration coverage spans
  `RknnBackend → devnpu → RocketNpu`; these remain host/CPU-oracle evidence, not
  physical NPU evidence.
- GGUF/model loading fails closed on malformed metadata, wrong dense shapes,
  duplicate tensor names, oversized layer tables, and bad quantized shapes.
- Board-only model artifact: `nix/models/smollm3-q8_0.manifest.json` and
  `nix/models/install-smollm3.sh`; flake package/app `r9-install-smollm3`; no
  host model fetch. Installer requires an Orange Pi 5 Pro device-tree model,
  refuses `/nix/store` and any second GGUF, verifies exact size/SHA-256, writes a
  metadata sidecar, and atomically renames to the canonical board path.

Host verification is recorded in `VERIFICATION.md`; raw logs are under
`target/gates/orangepi5pro-native-llm/`. Repeated passes passed: r9-infer 59
tests ×2, drivers 826 ×2, port 1368 (4 ignored) ×2, artifact `check.sh` ×2 plus
offline Nix evaluation, `cargo xtask check`/`clippy`, aarch64 `r9-infer` std
build, and Orange Pi all-off + `board-orangepi5pro,drv-rknn` compile builds.

Owner approval was recorded for the N0 `port/src/devnpu.rs` diff and the
three-worktree/model-artifact budget. No push was performed before this handoff.

## Disk and worktree state

- All three N0 worktrees (`r9-wt-native-llm-{model,rocket,artifact}`) were clean,
  integrated, removed, and pruned; branches `feat/native-llm-{model,rocket,artifact}`
  and their commits are retained.
- Maximum three active implementation worktrees plus `main`; remove each after
  integration.
- No model weights exist in the repo, `target/`, Nix store, or host temp space.
  The only authorized model is the canonical board file below.

## Remaining venue work (Orange Pi 5 Pro Linux agent host)

1. Sync `main` on the Linux agent host. Do not download the model on the
   development host; only the Orange Pi board may fetch it.
2. Board model install (on the board only):
   - `nix/models/smollm3-q8_0.manifest.json` pins repository
     `ggml-org/SmolLM3-3B-GGUF`, revision
     `4965cb60b150737b68a0408c36aeefb65078f894`, file `SmolLM3-Q8_0.gguf`,
     size `3,275,574,624`, SHA-256
     `8aa8cc74656137174a1988d993b00828e65a86fd68773412b632a75aa1373248`,
     license Apache-2.0.
   - Run `nix run .#r9-install-smollm3` on the Orange Pi (or
     `bash nix/models/install-smollm3.sh`). Verify the sidecar and that
     `/var/lib/r9-infer/models/` contains exactly one `.gguf` at the canonical
     path `/var/lib/r9-infer/models/SmolLM3-Q8_0.gguf`.
3. N1 CPU SmolLM3 (model worktree):
   - Borrowed/streamed GGUF storage; stop whole-file clone, whole-model
     FP32/FP16 conversion, quantized-sidecar duplication, and tied-embedding
     cloning; add explicit SmolLM3 config and global-layer NoPE; tokenizer
     pre-tokenization/special tokens/chat profile with golden vectors; bounded
     4K host KV.
   - Host synthetic fixtures first; then canonical GGUF CPU generation on the
     board with measured bounded memory and chat/reset/stop behavior.
4. N2 physical FP16 Rocket matmul (Rocket worktree):
   - Real NPU power/clock/reset sequencing, Rockchip IOMMU translation/attach/
     fault/teardown, scalable DMA/IOVA ownership, conservative boot clock,
     known-valid FP16 register program and linker.
   - Physical cases: `M=4,K=32,N=16`; multi-tile/K accumulation; `K=2048,N=2048`;
     `K=2048,N=512`; `K=2048,N=11008`; `K=11008,N=2048`; multicore N
     partitioning; timeout/reset/drain/cache/IOMMU fault tests.
5. N3 graph/batched prefill requires N1+N2; N4 hybrid requires N3; N5 hardening
   requires N4. Keep `drv-rknn` default-off until all physical gates pass; keep
   KV host-side at 4K; show `port/src` diffs at owner stops; no proprietary
   runtime/headers; no model conversion or alternate quantizations.

Build note: `cargo xtask build --arch aarch64 --config orangepi5pro --features drv-rknn`
overrides the config feature list and misses board features; use
`--features board-orangepi5pro,drv-rknn` (or the all-off config without
`--features`).

## Handoff package

The plan state archive is generated at
`target/gates/orangepi5pro-native-llm/r9-native-llm-n0-handoff.tar.gz` with the
four plan docs, this state file, artifact manifest/installer/check script, raw
verification logs, and a patch series for the N0 commits.
