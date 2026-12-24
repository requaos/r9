# Orange Pi 5 Pro Native SmolLM3 and Rocket Inference Plan

**Status:** N0 honest contracts and artifact baseline complete on host; N1/N2 next; execution in progress
**Date:** 2026-12-24
**Target:** Orange Pi 5 Pro 16 GB, Rockchip RK3588S
**Execution prompt:** [HANDOFF.md](HANDOFF.md)
**Workstream matrix:** [EXECUTION.md](EXECUTION.md)
**Evidence log:** [VERIFICATION.md](VERIFICATION.md)
**Current handoff state:** [STATE.md](STATE.md)

## 1. Objective

Bring up native SmolLM3 text generation on r9 using the official Q8_0 GGUF and an open Rocket NPU backend. The initial production shape is:

```text
NPU: eligible static-weight GEMMs during batched prefill
CPU: embedding, norms, RoPE/NoPE, attention glue, KV updates, sampling, and decode
```

The final acceptance target is live generation through `r9-infer` and `/mnt/llm`, with physical prefill offload, bounded memory, correct SmolLM3 behavior, and no silent fallback. It is not an NPU-everything target.

## 2. Locked constraints and non-goals

- Use only open-source code and references. Do not use `librknnrt`, `librkllmrt`, Rockchip proprietary headers, RKLLM, `.rkllm`, or a vendor-runtime compatibility layer.
- Do not convert the model to `.rknn` or `.rkllm`. The input is the official SmolLM3 Q8_0 GGUF.
- Do not use Mojo24x7/rk-llama.cpp or invisiofficial/rk-llama.cpp as a runtime reference because they require proprietary `librknnrt`. Their MIT-licensed architectural ideas are not needed for the initial implementation.
- Keep `drv-rknn` default-off until the physical acceptance gates pass. The NPU remains compute-only and gains no display, rendering, presentation, scanout, or rio API.
- Start with FP16 Rocket matmul. Add W8A8 only after FP16 correctness. Do not start with W4A4, Hadamard, low-rank reconstruction, or mixed quantization.
- Accelerate prefill first. Keep Q8_0 NEON decode unless measurements show an end-to-end NPU decode win.
- Keep KV cache host-side. Do not place KV in NPU weight buffers until `SET_ROWS`, attention, lifetime, and cache-coherency semantics exist.
- Start at 4096 tokens. Treat 8K/16K as later measured steps and 64K/128K plus YaRN as separate projects.
- Do not require a generic Jinja engine, flash-attention offload, multi-board inference, tensor parallelism, or out-of-tree clock patches in the initial implementation.
- Do not materialize a whole-model FP32 or FP16 conversion. Convert bounded tiles only.
- Do not claim physical success from host mocks. FP16/INT8 execution requires numeric tolerance tests, not mock bit equality.
- Do not download model weights on the development host. Model acquisition happens only on the Orange Pi.
- Do not distribute or bundle the model in r9 images, the Nix store, or a binary cache.
- Do not push without explicit owner approval. Show `port/src` diffs at owner stops and use atomic commits with no AI attribution.

## 3. Open reference set

| Reference | Revision | Use |
|---|---|---|
| [`gregordinary/rocket-userspace`](https://github.com/gregordinary/rocket-userspace) | `12254e48d965abe50b643109f14f9e0f318eeac6` | MIT Rocket register programs, native layouts, FP16/INT8 matmul, tiling, multicore submission, resident weights, and hardware tests |
| [`gregordinary/ggml-rocket`](https://github.com/gregordinary/ggml-rocket) | `054737713c543f89ca968550435776a1a323106e` | MIT GGUF/GGML offload policy, graph partitioning, prefill/decode routing, residency, and correctness tests |
| Mesa Rocket/Teflon | register database copied by `rocket-userspace` at Mesa `e46ee71b43b1693a2baf22740b0157e7d31b79cc` | Canonical PC/CNA/CORE/DPU register map and command semantics |
| [Linux `accel/rocket`](https://docs.kernel.org/accel/rocket/index.html) | current mainline documentation/source | Power, BO, mapping, submission, and fence responsibilities |
| [Upstream llama.cpp SmolLM3](https://github.com/ggml-org/llama.cpp/commit/08382869a2d6dca5d84710f2f82cc17a9696585a) | `08382869a2d6dca5d84710f2f82cc17a9696585a` | SmolLM3 graph, NoPE cadence, tied embeddings, and model semantics |

These projects are references, not proof of r9 behavior. `rocket-userspace` and `ggml-rocket` are AI-developed side projects; independently verify their encodings and claims. Do not import a Linux/ggml runtime wholesale.

Useful source locations:

- `rocket-userspace/src/npu_regcmd.c`
- `rocket-userspace/src/rocket_matmul.c`
- `rocket-userspace/third_party/mesa-rocket/registers.xml`
- `rocket-userspace/tests/{matmul_fp16_rocket,regcmd_golden_gate,rowmajor_matmul_probe}.c`
- `ggml-rocket/ggml-rocket.cpp` and its matmul/placement tests

## 4. Model artifact

Only this model is used by the program:

```text
Repository:
https://huggingface.co/ggml-org/SmolLM3-3B-GGUF

Revision:
4965cb60b150737b68a0408c36aeefb65078f894

File:
SmolLM3-Q8_0.gguf

Size:
3,275,574,624 bytes

SHA-256:
8aa8cc74656137174a1988d993b00828e65a86fd68773412b632a75aa1373248

License:
Apache-2.0
```

Canonical board path:

```text
/var/lib/r9-infer/models/SmolLM3-Q8_0.gguf
```

Do not download Q4_K_M, F16, BF16, alternative quantizations, or a second model for comparison. Use synthetic fixtures on the host and the one canonical GGUF on the board.

## 5. Current r9 facts that shape the work

1. `RknnBackend` does not map tensors before submission, while `RocketNpu` requires mapped tensors. Existing userland mocks do not enforce this requirement.
2. The 24-byte `R9NPUOP1` descriptor is not a Rocket register program, but `RocketNpu` treats model bytes directly as 64-bit register commands.
3. Submitted tensor IDs are resolved to IOVAs but are not patched into commands. A model linker is required.
4. `Pipeline::logits_for` processes each prompt token through `forward(token)`, and `ComputeBackend` exposes `matvec`, not batched `M×K×N` matmul.
5. The GGUF loader duplicates the file, dequantizes all weights to FP32, retains quantized sidecars, and clones tied embeddings. It cannot safely host a 3B model on 16 GB.
6. The forward pass applies RoPE to every layer. SmolLM3 requires NoPE on global layers 3, 7, 11, …, 35.
7. The ordinary CLI and `/mnt/llm` paths instantiate `CpuBackend` directly. The generated daemon also passes an unsupported `tcp!*!17042` argument.
8. Physical Orange Pi NPU evidence is pending. Real power/clock/reset/IOMMU programming is incomplete, and the current platform allocator provides only eight 2 MiB blocks.
9. The current synchronous per-operation transport performs hex-encoded writes/readback and immediate fence waits. It is unsuitable for graph-resident execution.

Reusable foundations include safe GGUF metadata parsing, Q8_0 reference arithmetic, NEON fallback, Venti CAS metadata, owner-checked NPU contexts, Rocket task scheduling, FDT inventory, MMIO/cache helpers, and IRQ wiring.

## 6. Target architecture

```text
Official SmolLM3 Q8_0 GGUF
        |
        v
Borrowed/streamed tensor storage
        |
        v
SmolLM3 graph builder
  - global-layer NoPE
  - GQA and host KV state
  - tied embeddings
  - tokenizer/chat profile
        |
        v
Graph and subgraph route planner
  |                         |
  |                         +-- CPU reference/NEON
  |                              - embedding and norms
  |                              - RoPE/NoPE and attention glue
  |                              - KV updates and sampling
  |                              - decode, initially
  |
  +-- Native Rocket backend
       - eligible static-weight GEMMs
       - batched prefill
       - FP16 first, W8A8 later
       - streamed/resident weights
       - asynchronous fences
       - logical tensor IDs -> IOVA linking
```

The graph representation must include tensor IDs, shapes, strides, dtypes, ownership, operator dependencies, static-versus-dynamic classification, memory planning, and explicit CPU fallback boundaries. Do not stretch the synchronous `ComputeBackend` into a graph API one method at a time.

## 7. Phases and gates

### N0 — Honest contracts and baseline

1. Add an integration test spanning `RknnBackend` → `devnpu` → `RocketNpu`.
2. Require mapped tensors for real submissions.
3. Reject `R9NPUOP1` as a Rocket program; separate high-level operation descriptions from compiled register images.
4. Fix cumulative model loading.
5. Define the logical tensor-to-IOVA linker contract at `RocketNpu::submit_inner`.
6. Add the board-only GGUF fetch manifest and atomic installer.
7. Establish the three-worktree execution matrix and disk budget.

**Gate:** invalid models fail closed, host mocks are labeled as CPU oracles, and flake evaluation on the host downloads nothing.

### N1 — SmolLM3 correctness on CPU

1. Replace whole-file cloning with borrowed or streamed tensor storage.
2. Stop whole-model FP32 dequantization and quantized sidecar duplication.
3. Share tied embeddings instead of cloning them.
4. Add explicit SmolLM3 configuration and global-layer NoPE behavior.
5. Implement required tokenizer pre-tokenization, special tokens, and a SmolLM3 chat profile with golden vectors.
6. Start with bounded 4K KV memory; defer FP16 KV until useful.
7. Validate synthetic host fixtures, then the canonical GGUF on the board.

**Gate:** coherent CPU generation from the canonical Q8_0 GGUF with measured bounded memory and correct chat/reset/stop behavior.

### N2 — Minimal physical Rocket FP16 matmul

1. Implement real NPU power/clock/reset sequencing.
2. Implement Rockchip IOMMU translation, attachment, faults, and teardown.
3. Replace the fixed DMA pool with scalable buffer/IOVA ownership and DMA-window-safe allocation.
4. Keep the conservative boot clock initially; clock patches are not a correctness prerequisite.
5. Emit and link one known-valid FP16 register program.
6. Progress through:
   - `M=4, K=32, N=16`;
   - multi-tile and K-accumulation cases;
   - `K=2048, N=2048`;
   - `K=2048, N=512`;
   - `K=2048, N=11008`;
   - `K=11008, N=2048`;
   - multicore N partitioning.
7. Test timeout, reset, drain, cache synchronization, and IOMMU faults.

**Gate:** correct physical FP16 matmul readback for the small case and every SmolLM3 projection shape.

### N3 — Graph IR and batched prefill

1. Add graph tensor/buffer identities independent of Rust pointers.
2. Represent static weights, activations, KV, and scratch ownership explicitly.
3. Add shape/stride validation, operator dependencies, supported-subgraph partitioning, and device-resident intermediates.
4. Add asynchronous submit/fence operations and kernel-side logical-to-IOVA linking.
5. Add `prefill(prompt, batch_size)` to populate KV and return final logits; retain the existing decode path.
6. Make CLI/VFS backend selection explicit and correct the generated daemon invocation.
7. Expose route counts and unexpected fallback statistics.

**Gate:** one SmolLM3 transformer layer matches CPU for RoPE and NoPE cases, followed by a correct multi-token prefill.

### N4 — Resident weights and full hybrid generation

1. Dequantize Q8_0 weights in bounded segments and pack FP16 Rocket layouts.
2. Stream weights initially; add resident handles only within a measured budget.
3. Preserve the canonical Q8_0 GGUF for CPU decode.
4. Add asynchronous Q/K/V and FFN gate/up scheduling where dependencies permit.
5. Replace hex transport with bulk binary or shared-memory transfer where profiling justifies it.
6. Add W8A8 weight/activation quantization and per-channel or per-group scales only after FP16 is correct.
7. Validate live generation through `r9-infer` and `/mnt/llm`.

**Gate:** physical prefill offload with CPU decode, bounded memory, correct SmolLM3 chat behavior, and no silent route failures.

### N5 — Optimization and hardening

1. Tune multicore scheduling and fused projections.
2. Compare FP16 and W8A8 quality, memory, and throughput.
3. Add flash-attention offload only where beneficial.
4. Measure 8K and 16K contexts and FP16 KV; do not claim 64K/128K from the initial gate.
5. Experiment with NPU decode only as a separately measured option.
6. Run sustained inference under memory pressure and DMA fragmentation.
7. Verify IOMMU faults, timeout, reset, drain, and cross-context isolation.
8. Enable `drv-rknn` by default only after every required physical gate passes.

## 8. Acceptance matrix

| Area | Required evidence |
|---|---|
| Contract | Invalid model images fail closed; mapped tensors and cumulative loading are tested |
| CPU model | Official Q8_0 generates coherently without whole-model FP32/FP16 conversion |
| SmolLM3 semantics | RoPE/NoPE layers, tied embeddings, GQA, tokenizer, chat template, EOS, and reset pass |
| Rocket operator | Small FP16 matmul and all SmolLM3 projection shapes pass on physical hardware |
| Memory | No peripheral-hole DMA, bounded model/KV/scratch ownership, fragmentation and pressure tests pass |
| Graph/prefill | One layer and then multi-token prefill match CPU with correct KV state |
| End to end | Live `r9-infer` and `/mnt/llm` generation with physical prefill offload and CPU decode |
| Observability | Status reports model hash, backend, routes, memory, and unexpected fallbacks |
| NoPE | Unique-fact retrieval beyond 4K passes before longer-context claims |
| Isolation | IOMMU faults, cross-context denial, timeout, reset, and drain pass; no display API exists |
| Packaging | Host evaluation downloads nothing; board has exactly one canonical GGUF and no proprietary runtime |
| Evidence | Host and physical results are separate; relevant host tests pass twice without accumulating worktrees |

## 9. Disk and artifact budget

- At most **three active implementation worktrees** plus the main integration checkout: model, Rocket, and artifact packaging.
- Reuse a worktree for dependent phases. Remove each workstream immediately after integration; do not create per-task or per-test worktrees.
- Keep exactly **one GGUF file** on the board at the canonical path. No alternate models, converted copies, Nix-store copies, temporary model copies, or model files in `target/`.
- Host tests use small synthetic fixtures only. Full-model tests run on the board against the canonical file.
- Keep raw logs under `target/gates/orangepi5pro-native-llm/` and retain concise results in `VERIFICATION.md`. Prune superseded logs with each phase.
- Do not run a global Nix garbage collection or delete unrelated workstreams as part of this program. Prune only reviewed, clean, redundant worktrees.
- Shallow-fetch open reference source only when needed and remove temporary reference checkouts after extracting the relevant contracts/tests.

## 10. Principal repository touchpoints

- `sys/src/libstd_r9/examples/r9-infer/src/{gguf,model,tokenizer,pipeline,backend,vfs,main}.rs`
- `sys/src/libstd_r9/examples/r9-infer/src/{npu,rknn}.rs` and tests
- `drivers/src/npu/*`
- `port/src/devnpu.rs` and port tests
- `aarch64/src/platform/orangepi5pro/{npu,drivers,trap}.rs`
- `aarch64/src/pagealloc.rs`
- `flake.nix`, `nix/models/*`, `THIRD_PARTY_LICENSES.md`
- `docs/orangepi5pro-native-llm/*`, `HowItWorks.md`, `UNSAFE-AUDIT.md`
