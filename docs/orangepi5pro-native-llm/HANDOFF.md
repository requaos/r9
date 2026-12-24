# Execution Handoff Prompt — Orange Pi 5 Pro Native SmolLM3 and Rocket Inference

You are the implementation agent for the native SmolLM3/Rocket program in:

```text
/Users/neilskinner/code/r9
```

Execute the approved plan; do not replace it with a new architecture or a vendor-runtime integration.

## Read first

Current execution state for the Linux/Orange Pi venue: [STATE.md](STATE.md).

1. `docs/orangepi5pro-native-llm/README.md` — authoritative scope, constraints, phases, artifact identity, and acceptance matrix.
2. `docs/orangepi5pro-native-llm/EXECUTION.md` — worktree ownership, dependencies, integration order, and pruning log.
3. `docs/orangepi5pro-native-llm/VERIFICATION.md` — required evidence and current status.
4. `docs/orangepi5pro-gpu-npu/{README,STATUS,VERIFICATION}.md` — existing accelerator boundary and physical-status baseline.
5. `sys/src/libstd_r9/examples/r9-infer/src/*` and tests — current GGUF, model, pipeline, NPU transport, CLI, and 9P implementation.
6. `drivers/src/npu/rocket.rs` and `drivers/src/npu/rocket_tests.rs` — current Rocket scheduler and mocks.
7. `port/src/devnpu.rs` and `aarch64/src/platform/orangepi5pro/{npu,drivers,trap}.rs` — namespace and platform gaps.
8. `.planning/PROJECT.md` and `UNSAFE-AUDIT.md` — owner approval, safety, and verification rules.

Open references only:

- `gregordinary/rocket-userspace` at `12254e48d965abe50b643109f14f9e0f318eeac6`
- `gregordinary/ggml-rocket` at `054737713c543f89ca968550435776a1a323106e`
- Mesa Rocket register database at `e46ee71b43b1693a2baf22740b0157e7d31b79cc`
- Linux `accel/rocket` documentation/source
- Upstream llama.cpp SmolLM3 commit `08382869a2d6dca5d84710f2f82cc17a9696585a`

## Non-negotiable requirements

- Use open-source code and references only. No `librknnrt`, `librkllmrt`, proprietary Rockchip headers, RKLLM, `.rkllm`, or vendor-runtime compatibility layer.
- Use only the official SmolLM3 Q8_0 GGUF identified in `README.md`. Do not convert it and do not download alternate models.
- Do not download model weights on the development host. Fetch only on the Orange Pi, outside the Nix store, at `/var/lib/r9-infer/models/SmolLM3-Q8_0.gguf`.
- Keep exactly one model file on the board. No alternate quantizations, converted copies, temporary copies, or model files in worktrees/`target/`.
- Keep at most three active implementation worktrees plus `main`: model, Rocket, and artifact packaging. Reuse them for dependent phases and remove each immediately after integration.
- Do not prune unrelated workstreams or run global Nix garbage collection. Before removing any worktree, confirm it is clean and its commits remain reachable from a branch.
- Start with FP16 Rocket matmul and CPU decode. Add W8A8 only after FP16 correctness. Do not start with W4, Hadamard, low-rank reconstruction, or mixed quantization.
- Keep KV host-side and start at 4096 tokens. Longer contexts and YaRN are separate measured work.
- Do not materialize whole-model FP32 or FP16 weights. Convert bounded tiles only.
- Keep `drv-rknn` default-off until physical gates pass. The NPU remains compute-only with no display/render/present API.
- Do not claim hardware success from host mocks. Record host and physical evidence separately.
- Do not push without explicit owner approval. Show `port/src` diffs at owner stops. Use atomic commits with no AI attribution.

## Execution model

Use three concurrent workstreams and one integration lead. No two agents edit the same file in the same worktree.

| Workstream | Suggested worktree / branch | Owned files |
|---|---|---|
| Model and CPU semantics | `/Users/neilskinner/code/r9-wt-native-llm-model` (`feat/native-llm-model`) | `r9-infer/src/{gguf,model,tokenizer,pipeline,backend,vfs,main}.rs`, `r9-infer/tests/{gguf,quantized,pipeline,vfs,venti_weights}.rs`, `r9-infer/tests/common/*` |
| Rocket and physical NPU | `/Users/neilskinner/code/r9-wt-native-llm-rocket` (`feat/native-llm-rocket`) | `drivers/src/npu/*`, `port/src/devnpu.rs`, `aarch64/src/platform/orangepi5pro/{npu,drivers,trap}.rs`, `aarch64/src/pagealloc.rs`, `r9-infer/src/{npu,rknn}.rs`, `r9-infer/tests/npu.rs`, related driver/port tests |
| Artifact packaging | `/Users/neilskinner/code/r9-wt-native-llm-artifact` (`feat/native-llm-artifact`) | `flake.nix`, `nix/models/*`, `THIRD_PARTY_LICENSES.md`, artifact tests |
| Integration lead | `/Users/neilskinner/code/r9` (`main`) | `r9-infer/src/lib.rs`, `r9-infer/Cargo.toml`, `docs/orangepi5pro-native-llm/*`, `HowItWorks.md`, `UNSAFE-AUDIT.md`, merges, owner stops, final verification |

Before creating worktrees, run `git worktree list --porcelain` and confirm the budget. Create only the workstream being dispatched. Integrate and remove completed worktrees before creating later ones.

## Dependency order

```text
N0 contracts/artifact ─┬─ N1 CPU SmolLM3 ───────┐
                       └─ N2 physical FP16 ─────┴─ N3 graph/prefill ─> N4 hybrid ─> N5 hardening
```

N1 and N2 may proceed concurrently after N0. N3 requires both N1 and N2. N4 requires N3. N5 requires N4.

## Phase instructions

### N0 — Honest contracts and baseline

- Add the cross-layer integration test first.
- Require mapped tensors, reject `R9NPUOP1` as Rocket code, fix cumulative loading, and define the linker contract.
- Add the board-only GGUF manifest and atomic installer.
- Establish the worktree and disk matrices.

Stop only when invalid models fail closed and host evaluation downloads nothing.

### N1 — CPU SmolLM3

- Implement borrowed/streamed GGUF storage, tied-weight sharing, SmolLM3 NoPE, tokenizer/chat behavior, and bounded KV.
- Use synthetic fixtures on the host. Use the canonical GGUF only on the board.
- Do not begin NPU numerics until CPU generation is coherent and measured.

### N2 — Physical FP16 matmul

- Implement real power/clock/reset, IOMMU, scalable DMA/IOVA, and address fixups.
- Use open register encodings and golden tests.
- Prove the small FP16 case and then every SmolLM3 projection shape on physical hardware.
- Keep the conservative boot clock initially.

### N3 — Graph and prefill

- Add graph tensor IDs, shapes, strides, ownership, dependencies, subgraph partitioning, device-resident intermediates, and asynchronous fences.
- Link logical tensor IDs to IOVAs in the kernel.
- Add batched prefill and explicit backend selection; fix the generated daemon invocation.
- Prove one layer and then multi-token prefill against CPU.

### N4 — Full hybrid

- Stream bounded FP16 weight tiles first; add budgeted residency only after measurement.
- Preserve the Q8_0 file for CPU decode.
- Add asynchronous independent submissions and bulk transfer where profiling justifies them.
- Add W8A8 only as a separately validated optimization.
- Prove live generation through `r9-infer` and `/mnt/llm`.

### N5 — Hardening

- Tune multicore/fused execution, compare FP16/W8A8, and measure 8K/16K contexts.
- Test memory pressure, fragmentation, IOMMU faults, timeout, reset, drain, and cross-context isolation.
- Keep `drv-rknn` default-off until all required physical evidence exists.

## Verification protocol

For every phase:

1. Commit RED tests first and a small end-to-end tracer before expanding.
2. Implement the tracer, then complete the positive and negative matrix.
3. Run relevant tests twice without accumulating worktrees:
   - `cargo test --manifest-path sys/src/libstd_r9/examples/r9-infer/Cargo.toml`
   - `cargo test -p drivers`
   - `cargo test -p port`
   - `cargo xtask check`
   - `cargo xtask clippy`
   - `cargo xtask test`
   - `cargo xtask test-9p`
   - `cargo xtask test-user`
   - `cargo xtask std --arch aarch64 --program r9-infer`
   - `cargo xtask build --arch aarch64 --config orangepi5pro --features drv-rknn`
   - `git diff --check`
4. Run only the commands affected by the workstream; do not trade disk for redundant full-suite runs.
5. Record exact commits, commands, results, memory use, and limitations in `VERIFICATION.md`.
6. Keep raw logs under `target/gates/orangepi5pro-native-llm/` and prune superseded logs with each phase.
7. Document new unsafe sites in `UNSAFE-AUDIT.md` and update `HowItWorks.md` when behavior lands.
8. Obtain owner approval for `port/src` changes before integration. Do not push without explicit approval.

## Completion evidence

Do not declare completion until all are demonstrated:

- Invalid models fail closed and real submissions require mapped tensors.
- Official Q8_0 SmolLM3 generates coherently on CPU without whole-model FP32/FP16 conversion.
- Small FP16 matmul and every SmolLM3 projection shape pass on physical hardware.
- One transformer layer and multi-token prefill match CPU for RoPE and NoPE cases with correct KV state.
- Live `r9-infer` and `/mnt/llm` generation uses physical prefill offload and CPU decode with no silent fallback.
- Memory, IOMMU, timeout, reset, drain, and cross-context isolation pass under pressure.
- Unique-fact retrieval beyond 4K passes before longer-context claims.
- Host evaluation downloads nothing; the board contains exactly one canonical GGUF and no proprietary runtime.
- Completed worktrees are removed and no model copies remain.

Return a final report containing:

- Phase/task status and commit IDs.
- Files changed and integration conflicts resolved.
- Tests run and results, including repeat passes.
- Physical hardware evidence and memory/performance measurements.
- Owner approvals received.
- Worktrees pruned and disk/model-artifact status.
- Remaining venue-only or hardware-pending work.

## Start now

Inspect the current tree and existing worktrees, confirm the three-worktree budget, create the file-ownership matrix, and dispatch N0 contract, model, Rocket, and artifact work in the stated ownership boundaries. Keep model and physical-hardware validation on the Orange Pi and keep all implementation and references non-proprietary.
