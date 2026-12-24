# Orange Pi 5 Pro native SmolLM3/Rocket verification log

All implementation and physical rows begin pending. Host mocks and synthetic
fixtures do not satisfy physical acceptance rows. Record exact commits, commands,
hardware configuration, artifact hash, memory use, and limitations for every result.

## Acceptance matrix

| Gate | Required evidence | Status | Date / commit / evidence |
|---|---|---|---|
| N0 invalid-model contract | `R9NPUOP1` rejected as Rocket code; real submissions require mapped tensors; cumulative model loading tested | Pending | — |
| N0 artifact installer | Host evaluation downloads nothing; board installer verifies size/SHA-256 and atomically installs one canonical GGUF outside the Nix store | Pending | — |
| N1 GGUF memory | No whole-file duplicate, whole-model FP32/FP16 conversion, quantized sidecar duplication, or tied-embedding clone | Pending | — |
| N1 SmolLM3 semantics | RoPE/NoPE layers, GQA, tied embeddings, tokenizer, chat profile, EOS, and reset pass | Pending | — |
| N1 CPU generation | Canonical Q8_0 generates coherently on the board with bounded measured memory | Pending | — |
| N2 small FP16 matmul | `M=4, K=32, N=16` completes on physical hardware with correct readback | Pending | — |
| N2 projection shapes | `2048×2048`, `2048×512`, `2048×11008`, and `11008×2048` K/N cases pass on physical hardware | Pending | — |
| N2 platform faults | Timeout, reset, drain, cache sync, DMA-window, and IOMMU fault tests pass | Pending | — |
| N3 graph/prefill | One transformer layer matches CPU for RoPE and NoPE cases; multi-token prefill produces correct KV state | Pending | — |
| N3 observability | CLI/VFS backend selection works; daemon argv is valid; route counts and unexpected fallbacks are visible | Pending | — |
| N4 full hybrid | Live `r9-infer` and `/mnt/llm` generation uses physical prefill offload and CPU decode with no silent fallback | Pending | — |
| N4 memory/residency | Bounded streamed/resident weights and KV under pressure; original Q8_0 remains available for CPU decode | Pending | — |
| N4 NoPE regression | Unique-fact retrieval beyond 4K passes before longer-context claims | Pending | — |
| N5 isolation | IOMMU faults, cross-context denial, timeout, reset, drain, and no-display API checks pass under pressure | Pending | — |
| N5 optimization | FP16/W8A8 quality, memory, and throughput compared; 8K/16K measured separately; no unverified 64K/128K claim | Pending | — |
| Packaging | Exactly one canonical GGUF on the board and no proprietary runtime or model copies | Pending | — |
| Worktree hygiene | Completed worktrees removed; branches/commits retained; no accumulated model or log copies | Pending | — |

## Standard verification commands

Run only the commands affected by a workstream, twice without accumulating worktrees:

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/r9-infer/Cargo.toml
cargo test -p drivers
cargo test -p port
cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test-9p
cargo xtask test-user
cargo xtask std --arch aarch64 --program r9-infer
cargo xtask build --arch aarch64 --config orangepi5pro --features drv-rknn
git diff --check
```

Raw logs belong under `target/gates/orangepi5pro-native-llm/`. Prune superseded logs
with each phase and summarize the final result here.

## Artifact identity

```text
Model: SmolLM3-Q8_0.gguf
Revision: 4965cb60b150737b68a0408c36aeefb65078f894
Size: 3,275,574,624 bytes
SHA-256: 8aa8cc74656137174a1988d993b00828e65a86fd68773412b632a75aa1373248
Board path: /var/lib/r9-infer/models/SmolLM3-Q8_0.gguf
License: Apache-2.0
```

No other model is authorized for this program. No proprietary runtime is authorized.

## Physical evidence template

| Field | Value |
|---|---|
| Board / RAM | Orange Pi 5 Pro / 16 GB |
| r9 commit | Pending |
| Kernel config and features | Pending |
| NPU clock / boot firmware / SPLL state | Pending |
| Model SHA-256 | `8aa8cc74…3248` |
| Rocket register-program revision/reference | Pending |
| Test command | Pending |
| Result | Pending |
| Peak memory | Pending |
| Prefill/decode rates | Pending |
| Temperature / throttling | Pending |
| Unexpected fallbacks | Pending |
| Raw log | Pending |

## Current baseline

- No implementation or physical acceptance has been recorded.
- Existing `docs/orangepi5pro-gpu-npu/VERIFICATION.md` still marks physical NPU
  bring-up and real model inference as pending.
- Nineteen clean redundant worktrees from the previous program were removed after
  confirming their commits remained reachable from branches; approximately 52 GB
  was reclaimed. No model or proprietary artifact was downloaded.
