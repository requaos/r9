# Orange Pi 5 Pro native SmolLM3/Rocket execution matrix

Execution lead: main integration worktree `/Users/neilskinner/code/r9` (`main`).
No two worktrees edit the same file; the integration lead lands each workstream's
commits in dependency order and removes its checkout immediately afterward.

## Worktree and file-ownership matrix

| Workstream | Phase | Worktree / branch | Owned files | Status |
|---|---|---|---|---|
| Main integration | all | `/Users/neilskinner/code/r9` (`main`) | `docs/orangepi5pro-native-llm/*`, `HowItWorks.md`, `UNSAFE-AUDIT.md`, merges, owner stops, final verification | active planning |
| Contract and model/CPU semantics | N0/N1, later N3/N4 | `/Users/neilskinner/code/r9-wt-native-llm-model` (`feat/native-llm-model`) | `sys/src/libstd_r9/examples/r9-infer/src/{gguf,model,tokenizer,pipeline,backend,vfs,main}.rs`, `tests/{gguf,quantized,pipeline,vfs,venti_weights}.rs`, `tests/common/*` | not created |
| Rocket and physical NPU | N0/N2, later N3/N4 | `/Users/neilskinner/code/r9-wt-native-llm-rocket` (`feat/native-llm-rocket`) | `drivers/src/npu/*`, `port/src/devnpu.rs`, `aarch64/src/platform/orangepi5pro/{npu,drivers,trap}.rs`, `aarch64/src/pagealloc.rs`, `sys/src/libstd_r9/examples/r9-infer/src/{npu,rknn}.rs`, `tests/npu.rs`, related driver/port tests | not created |
| Artifact packaging | N0 and final packaging | `/Users/neilskinner/code/r9-wt-native-llm-artifact` (`feat/native-llm-artifact`) | `flake.nix`, `nix/models/*`, `THIRD_PARTY_LICENSES.md`, artifact tests | not created |

The model and Rocket worktrees may be reused for N3/N4 after their initial work
integrates. Create them only when the corresponding work is dispatched. Do not
create per-task, per-test, or per-phase worktrees.

## Dependency DAG

```text
N0 honest contracts + artifact installer
  |                         |
  v                         v
N1 CPU SmolLM3             N2 physical FP16 matmul
  |                         |
  +-----------+-------------+
              v
       N3 graph IR + batched prefill
              |
              v
       N4 resident weights + full hybrid
              |
              v
       N5 optimization + hardening
```

N1 and N2 are independent after N0. N3 requires both. N4 requires N3. N5 requires N4.

## Shared-file integration owners

| File or area | Owner |
|---|---|
| `docs/orangepi5pro-native-llm/*` | Integration lead |
| `HowItWorks.md`, `UNSAFE-AUDIT.md` | Integration lead |
| `port/src/devnpu.rs` | Rocket workstream; owner approval required before integration |
| `aarch64/src/platform/orangepi5pro/board.rs` | Integration lead; Rocket changes serialize through the lead |
| `aarch64/src/platform/orangepi5pro/{npu,drivers,trap}.rs` | Rocket workstream |
| `aarch64/src/pagealloc.rs` | Rocket workstream |
| `sys/src/libstd_r9/examples/r9-infer/src/{npu,rknn}.rs` and `tests/npu.rs` | Rocket workstream |
| `sys/src/libstd_r9/examples/r9-infer/src/lib.rs` and `Cargo.toml` | Integration lead; changes serialize through the lead |
| Other `r9-infer/src/*` and tests | Model workstream |
| `flake.nix`, `nix/models/*`, `THIRD_PARTY_LICENSES.md` | Artifact workstream |
| `nix/lib/hardware.nix`, `nix/modules/r9/hardware.nix`, board defaults | Integration lead; enable only after physical gates |

## Workstream contracts

### Model and CPU semantics

- N0: add model-loading and invalid-contract fixtures required by the integration test.
- N1: borrowed/streamed GGUF storage, tied-weight sharing, SmolLM3 configuration,
  global-layer NoPE, tokenizer/chat profile, bounded KV, and CPU evidence.
- N3/N4: graph builder, batched prefill, explicit backend selection, and hybrid
  model integration with the Rocket workstream.
- Host tests use synthetic fixtures only. Full-model tests use the canonical GGUF
  on the Orange Pi and never copy it into the checkout.

### Rocket and physical NPU

- N0: mapped-tensor enforcement, invalid-model rejection, cumulative loading,
  and the logical-to-IOVA linker contract.
- N2: real power/clock/reset, IOMMU, scalable DMA/IOVA, FP16 register encoding,
  physical matmul, and fault/reset/drain evidence.
- N3/N4: asynchronous graph execution, address fixups, device-resident buffers,
  streamed/resident weights, and route statistics.
- `port/src` changes require owner review before integration.

### Artifact packaging

- N0: board-only manifest and atomic installer for the one canonical Q8_0 GGUF.
- Verify size and SHA-256, install outside the Nix store, and prove host evaluation
  downloads nothing.
- Keep the Apache-2.0 model license and source revision with the installed metadata.
- Do not add a proprietary runtime, converted model, or second GGUF to any output.

## Disk and worktree budget

- Maximum: three active implementation worktrees plus `main`.
- Reuse workstreams for dependent phases and remove each immediately after integration.
- Before removal, require `git status --porcelain` to be empty and confirm all commits
  remain reachable from a branch. Removal deletes ignored build artifacts as intended.
- Keep exactly one model at `/var/lib/r9-infer/models/SmolLM3-Q8_0.gguf` on the board.
- Do not create model copies in the Nix store, worktrees, `target/`, `/tmp`, or test fixtures.
- Keep raw logs under `target/gates/orangepi5pro-native-llm/` and prune superseded logs
  with each phase. Concise results belong in `VERIFICATION.md`.
- Shallow-fetch open reference source only when needed and remove temporary checkouts
  after extracting the relevant contracts/tests.
- Do not run global Nix garbage collection or prune unrelated workstreams.

## Pruning log

| Date | Action | Result |
|---|---|---|
| 2026-12-24 | Audited 19 clean Orange Pi worktrees from the previous GPU/NPU program: detached final/verify checkouts and integrated P0–P5 workstreams. Confirmed no uncommitted files and that every commit remained reachable from a branch. Removed the checkouts with `git worktree remove` and ran `git worktree prune`. Other workstreams were untouched. | Approximately 52 GB reclaimed; branches and commits preserved |

## Owner approval log

| Date | Stop | Decision |
|---|---|---|
| 2026-12-24 | Native direction and open-only reference set | Approved by owner; no proprietary runtime or headers |
| 2026-12-24 | Disk/worktree/model-artifact budget | Approved by owner; at most three active worktrees and one canonical GGUF |

## Current integration status

- Planning documents created; no implementation phase has started.
- Physical Orange Pi NPU evidence remains pending.
- No model weights or proprietary artifacts have been downloaded.
