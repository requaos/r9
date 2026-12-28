# `inference` suite

> **Status:** Planning only; the flow is proposed and unexecuted. The experiment is not runnable until its KV-cache scaling oracle is made measurable.
> **Reference baseline:** the canonical experiment catalog and distributed inference design notes as of 2026-12-28.
> **Scope:** Baseline two-node distributed inference, distinct from the inference-stage migration experiment `mig.c5-infer-stage`.

The proposed subset splits one model across exactly two compute nodes. `cpu01` owns layers 0..15; `cpu02` owns layers 16..31 and the LM head. The activation stream is AEAD-protected.

```mermaid
flowchart LR
  R[term01<br/>fixed prompt and reference verifier]
  A[cpu01<br/>layers 0..15 and KV shard]
  B[cpu02<br/>layers 16..31 LM head and KV shard]
  V[venti01<br/>defined model fixture]
  V --> A
  V --> B
  R --> A
  A -->|AEAD activations| B
  B -->|generated tokens| R
```

## `infer.two-node-pipeline`

**Functional oracle:** Split layers 0..15 and 16..31+LM head across two nodes, stream activations over AEAD, and verify generation plus KV-cache scaling against a defined reference. The vague phrase “linear KV-cache scaling” **must receive a measurable oracle before the experiment becomes runnable**.

This **proposed flow** fails closed during definition/preflight if the reference, cache-size series, scaling metric, or acceptance tolerance is absent. No threshold is invented on this page.

```mermaid
sequenceDiagram
  participant R as Runner and reference verifier
  participant A as cpu01 layers 0..15
  participant B as cpu02 layers 16..31 plus LM head
  participant V as venti01 model fixture
  Note over R,V: Proposed setup, unexecuted
  R->>R: Require defined reference and measurable KV-cache scaling oracle
  R--xR: Fail definition if metric series or tolerance is unspecified
  R->>V: Load fixed model tokenizer prompts and generation parameters
  R->>A: Assign layers 0 through 15 and local KV shard
  R->>B: Assign layers 16 through 31 plus LM head and local KV shard
  Note over R,V: Proposed stimulus and messages
  R->>A: Submit fixed generation request
  A->>A: Execute first-half layers and update KV shard
  A->>B: Stream authenticated encrypted activations
  B->>B: Execute second-half layers LM head and KV update
  B-->>R: Stream generated tokens and cache measurements
  R->>R: Repeat defined cache-size series for scaling evaluation
  Note over R,V: Proposed assertions
  R->>R: Verify exact layer split and AEAD activation stream
  R->>R: Compare generated tokens with defined reference
  R->>R: Evaluate KV-cache scaling only against approved measurable oracle
  Note over R,V: Proposed teardown
  R->>R: Preserve model reference tokens AEAD evidence and cache series
  R->>R: Zeroize session material and clean isolated resources
```

A future runnable definition must name the reference model/runtime, deterministic generation settings, KV-cache sizes, scaling formula, and acceptance bounds. Until then, even correct token generation cannot make the complete experiment GREEN.

**Sources:** [catalog oracle and runnable-definition blocker](../../../minimega-experiments/EXPERIMENTS.md#10-fleet-vm-and-inference); [distributed LLM design notes](../../../r9-distributed-llm-plan.md), lines 233-241.

## Benchmarks

Token latency and throughput may be reported separately with venue identity. KV-cache scaling is part of the functional oracle but is currently **undefined and blocking**; it must not be relabeled as an optional benchmark to bypass the missing measurable definition.
