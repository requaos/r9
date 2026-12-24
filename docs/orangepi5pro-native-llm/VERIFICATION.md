# Orange Pi 5 Pro native SmolLM3/Rocket verification log

All implementation and physical rows begin pending. Host mocks and synthetic
fixtures do not satisfy physical acceptance rows. Record exact commits, commands,
hardware configuration, artifact hash, memory use, and limitations for every result.

## Acceptance matrix

| Gate | Required evidence | Status | Date / commit / evidence |
|---|---|---|---|
| N0 invalid-model contract | `R9NPUOP1` rejected as Rocket code; real submissions require mapped tensors; cumulative model loading tested | PASS (host/CPU oracle) | 2026-12-24 · model `b684bcd3`, `68745fb6`, `f2c63415`; Rocket `5b509d74`, `720c0e4b` · `tests/npu.rs` cross-layer `RknnBackend → devnpu → RocketNpu`; `drivers/src/npu/rocket_tests.rs` contract/cumulative/linker tests; `port/tests/devgpu_backend_test.rs`; logs `target/gates/orangepi5pro-native-llm/` |
| N0 artifact installer | Host evaluation downloads nothing; board installer verifies size/SHA-256 and atomically installs one canonical GGUF outside the Nix store | PASS (host/synthetic; board install pending) | 2026-12-24 · artifact `f1d350d3`..`88f312a9` · `nix/models/{smollm3-q8_0.manifest.json,install-smollm3.sh,check.sh}`, flake package/app; `bash nix/models/check.sh` twice + `R9_MODEL_CHECK_NIX_EVAL=1`; offline `nix eval`/`nix flake show`; model not downloaded; logs `artifact-*.log` |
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
| Worktree hygiene | Completed worktrees removed; branches/commits retained; no accumulated model or log copies | N0 pass; final pending | 2026-12-24 · Three N0 worktrees clean and removed; branches `feat/native-llm-{model,rocket,artifact}` retained; no `.gguf` in repo/target; logs kept only under `target/gates/orangepi5pro-native-llm/` |

## N0 host evidence (2026-12-24)

Main integration commits: planning `a6868d54`, host test dependencies `9c0d41c8`;
model workstream `b684bcd3`, `68745fb6`, `f2c63415`; artifact workstream
`f1d350d3`, `5f18456e`, `dc59981d`, `15e9b980`, `d2f9de66`, `3917e204`,
`88f312a9`; Rocket workstream `5b509d74`, `720c0e4b`.

| Check | Result | Evidence / notes |
|---|---|---|
| `cargo test --manifest-path sys/src/libstd_r9/examples/r9-infer/Cargo.toml` ×2 | PASS (59 tests each pass; 0 failed) | gguf 17, npu 16, pipeline 9, quantized 9, venti_weights 5, venus 2, vfs 1; includes cross-layer host test `integration_rknn_devnpu_rocket_enforces_mapping_and_rejects_operation_descriptors` |
| `cargo test -p drivers` ×2 | PASS (826 passed; 0 failed) | Rocket descriptor rejection, cumulative chunk load, mapped-tensor and logical-tensor-to-IOVA linker tests; logs `drivers-pass{1,2}.log` |
| `cargo test -p port` ×2 | PASS (1368 passed; 0 failed; 4 ignored each pass) | devnpu cumulative load progress, mapped submit refusal, owner/lifetime regression tests; logs `port-pass{1,2}.log` |
| `bash nix/models/check.sh` ×2 | PASS | Synthetic fixture only, stubbed fetch, exact size/SHA verification, wrong-board/size/SHA, `/nix/store` refusal, second-GGUF refusal, atomic replace, metadata sidecar; logs `artifact-pass{1,2}.log` |
| `R9_MODEL_CHECK_NIX_EVAL=1 bash nix/models/check.sh` | PASS | Offline flake evaluation resolves `r9-install-smollm3`; log `artifact-nix-eval.log` |
| `nix eval --offline --raw .#packages.<system>.r9-install-smollm3.name` (3 systems) | PASS | Returned `r9-install-smollm3`; package carries installer + manifest only, never model |
| `nix build --offline --no-link --print-out-paths .#packages.aarch64-darwin.r9-install-smollm3` | PASS | Built package; packaged wrapper exercised with stubbed curl and synthetic manifest |
| `cargo xtask check` | PASS | Exit 0; log `xtask-check.log` |
| `cargo xtask clippy` | PASS | Exit 0; pre-existing x86_64 warnings only; log `xtask-clippy.log` |
| `cargo xtask std --arch aarch64 --program r9-infer` | PASS | Built `target/std/aarch64/r9-infer.elf` (1,022,224 bytes); log `xtask-std-r9-infer.log` |
| `cargo xtask build --arch aarch64 --config orangepi5pro --features board-orangepi5pro,drv-rknn` | PASS (compile only) | `--features` overrides config features, so board features are included explicitly; log `xtask-build-opi-rknn.log` |
| `cargo xtask build --arch aarch64 --config orangepi5pro` (all-off) | PASS (compile only) | Log `xtask-build-opi-alloff.log` |
| `git diff --check` | PASS | Clean |
| Model-artifact scan | PASS | `find . -name '*.gguf' -not -path './.git/*'` returned no files; no model downloaded on host |

Notes / limitations: all RknnBackend→devnpu→RocketNpu evidence is host/CPU-oracle
evidence; the userland mock executes CPU reference kernels and is not physical NPU
evidence. Model fixture tests are synthetic and small (<16 KiB; no large artifacts).
No new `unsafe` sites were added by N0 (changes are safe Rust and shell/Nix).
N1–N5 and all physical Orange Pi rows remain pending. Raw logs are retained only
under `target/gates/orangepi5pro-native-llm/`.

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

- N0 host contracts and artifact baseline are complete; N1–N5 and all physical
  Orange Pi acceptance rows remain pending.
- Existing `docs/orangepi5pro-gpu-npu/VERIFICATION.md` still marks physical NPU
  bring-up and real model inference as pending.
- Nineteen clean redundant worktrees from the previous program were removed after
  confirming their commits remained reachable from branches; approximately 52 GB
  was reclaimed. The three N0 worktrees were removed after integration with
  branches/commits retained. No model or proprietary artifact was downloaded.
