# `migration.gpu` suite

> **Status:** Planning only; both flows are proposed and unexecuted on minimega.
> **Reference baseline:** canonical identity-bearing migration, Venus/GPU, and host migration fixtures as of 2026-12-28.
> **Scope:** Mid-token inference-stage migration and graphical rio round-trip migration.

The proposed subset requires Venus/GPU capability on the terminal and compute guests. `venti01` supplies model weights but must not receive a weight copy during inference-stage migration; the display/input path remains attached to the application across the rio round-trip. Process state in these flows uses canonical `R9PSNAP\0` with the mandatory `R9LOGIN\0` identity block; anonymous or missing-identity transfer is rejected. Current `tools/mig-verify` host fixtures cover Venus freeze, state replay, and Venti weight skipping; the live graphical round-trip and all minimega runs remain unexecuted.

```mermaid
flowchart LR
  V[venti01<br/>shared model weights]
  T[term01<br/>Venus rio input and display]
  C[cpu02<br/>remote Venus and migration target]
  I1[cpu03<br/>inference stage 1]
  I2[cpu04<br/>remote inference stage 2]
  V --> I1
  V --> I2
  I1 -->|AEAD activations| I2
  T -->|local or remote rio| C
  C -->|AEAD damage frames| T
```

## `mig.c5-infer-stage`

**Functional oracle:** Migrate inference stage 1 mid-token while stage 2 remains remote; skip Venti weight copying, replay Venus pipelines, preserve monotonic fences, and match reference tokens bit-for-bit.

This **proposed flow** pauses during token generation, not between requests, and verifies that stage 2's identity/session and Venti weight-open counts remain unchanged.

```mermaid
sequenceDiagram
  participant R as Runner
  participant S as Source stage 1
  participant T as Target stage 1
  participant I2 as Remote stage 2
  participant V as venti01 weights
  participant G as Venus pipeline tracker
  Note over R,G: Proposed setup, unexecuted
  R->>V: Load shared weights and record copy and open counters
  R->>S: Start stage 1 with Venus pipelines
  R->>I2: Start remote stage 2 and fixed reference generation
  Note over R,G: Proposed stimulus and messages
  S->>I2: Stream mid-token activations over established channel
  R->>S: Freeze stage 1 during token and checkpoint KV and pipeline state
  S->>T: Migrate stage 1 state with canonical R9PSNAP and R9LOGIN identity without copying Venti weights
  T->>G: Replay Venus pipelines and continue monotonic fence sequence
  T->>I2: Resume activation stream to same remote stage 2
  I2-->>T: Continue token generation from migrated state
  R->>V: Verify no weight copy occurred
  Note over R,G: Proposed assertions
  R->>R: Verify mid-token migration and stage 2 remained remote
  R->>R: Verify canonical identity snapshot zero Venti weight copying pipeline replay and monotonic fences
  R->>R: Compare every generated token bit-for-bit with reference
  Note over R,G: Proposed teardown
  R->>G: Preserve token streams fence traces weight counters and pipeline logs
  R->>R: Stop pipeline and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#52-migrationgpu); [cluster migration verification plan](../../../r9-m8-cluster-verification-plan.md), line 793; [host GPU migration fixture](../../../../tools/mig-verify/README.md).

## `mig.c6-rio-roundtrip`

**Functional oracle:** Migrate a graphical app `term01→cpu02→term01`, demoting to remote AEAD damage and re-promoting to local zero-copy VRAM while preserving input/display.

The **proposed flow** requires a real graphical driver that injects input and validates displayed frames in all three phases: initial local, remote migrated, and returned local.

```mermaid
sequenceDiagram
  participant R as Runner
  participant T as term01 app and display
  participant C as cpu02 remote target
  participant U as Input and display driver
  Note over R,U: Proposed setup, unexecuted
  R->>T: Start graphical app with local zero-copy VRAM and rio display
  R->>U: Inject baseline input and capture reference display
  Note over R,U: Proposed stimulus and messages
  R->>T: Migrate running app term01 to cpu02
  T->>C: Transfer app window and rendering state
  C->>T: Demote display path to remote AEAD damage frames
  U->>C: Inject input through existing app session
  C-->>U: Return updated remote display
  R->>C: Migrate same app cpu02 back to term01
  C->>T: Return app rendering and window state
  T->>T: Re-promote to local zero-copy VRAM
  U->>T: Inject post-return input and capture display
  Note over R,U: Proposed assertions
  R->>R: Verify exact term01 cpu02 term01 route and both path transitions
  R->>R: Verify remote AEAD damage then local zero-copy VRAM
  R->>R: Verify input session and correct display continuity throughout
  Note over R,U: Proposed teardown
  R->>U: Preserve input events frame comparisons and migration path traces
  R->>R: Stop app and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#52-migrationgpu); [cluster migration verification plan](../../../r9-m8-cluster-verification-plan.md), line 794; [mandatory real-driver checks](../../../minimega-experiments/VERIFICATION.md#5-mandatory-negative-and-adversarial-checks).

## Benchmarks

This suite has no numeric performance gate in the baseline. Migration pause, frame rate, and damage bandwidth may be reported as separate benchmarks; they cannot replace token, fence, weight-copy, input/display, AEAD, or zero-copy assertions.
