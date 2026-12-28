# `control` suite

> **Status:** Planning only; proposed and unexecuted.
> **Reference baseline:** the canonical experiment catalog, verification ledger, and pinned minimega protocol references as of 2026-12-28.
> **Scope:** One infrastructure gate. It is not counted among the 67 functional source scenarios and does not prove any higher-level scenario.

The proposed topology uses one native guest at a time, controlled by actual pinned minimega. The same experiment must run twice on native aarch64 and twice on native x86_64; arrows show control and response direction, not a claim of working interoperability.

```mermaid
flowchart LR
  R[experiment runner]
  MM[pinned minimega<br/>native cc server]
  G[cpu01<br/>r9-cc guest agent]
  R -->|vm cc requests| MM
  MM -->|RON and Go-gob| G
  G -->|native responses and files| MM
  MM -->|correlated results| R
```

## `control.native-cc`

**Functional oracle:** Against actual minimega, prove the RON/gob handshake, readiness, foreground/background execution, exit/stdout/stderr, command IDs, kill/cancel, binary and large chunked send/receive, executable modes, response correlation, and reconnect. Malformed, truncated, unsupported-version, and out-of-order protocol input must fail closed in the host protocol gates before live execution.

The **proposed flow** below interleaves unrelated responses deliberately so correlation is tested rather than assumed. Message names describe required semantics; they are not a claim that a driver or API already exists.

```mermaid
sequenceDiagram
  autonumber
  participant R as Runner
  participant M as Actual minimega
  participant G as Guest r9-cc
  Note over R,G: Proposed setup, unexecuted
  R->>M: Create isolated namespace and boot native guest
  G->>M: Initiate RON handshake and announce readiness
  M-->>R: Native cc ready with negotiated identity
  Note over R,G: Proposed stimulus and native messages
  R->>M: Stage binary and large chunked files with executable mode
  M->>G: Go-gob file messages and chunks
  G-->>M: File responses with sizes and digests
  R->>M: Start foreground command and two background commands
  M->>G: Execute commands with distinct command IDs
  G-->>M: Background B stdout then background A stderr
  G-->>M: Foreground stdout stderr and exit status
  R->>M: Kill one background command and cancel another
  M->>G: Deliver kill and cancel by command ID
  G-->>M: Return terminal status for both commands
  R->>M: Request large binary guest-to-host receive
  G-->>M: Chunked file response interleaved with command responses
  R->>M: Drop transport and reconnect to the same guest
  G->>M: Re-establish native RON session
  M-->>R: Recover outstanding results without ID confusion
  Note over R,G: Proposed assertions
  R->>R: Verify readiness modes digests chunks output exits and correlation
  R->>R: Verify killed and cancelled jobs are reaped and reconnect is sound
  Note over R,G: Proposed teardown, evidence retained first
  R->>M: Collect responses logs and result then destroy only this namespace
```

A GREEN result requires exact sent/received digests, preserved binary bytes and executable modes, complete large transfers, correct stdout/stderr/exit attribution, unique command-ID correlation under interleaving, confirmed kill/cancel and reaping, and a reconnect that neither loses nor duplicates outstanding results. Private NDJSON/MMCC traffic is explicitly not accepted. There are no benchmark assertions in this gate.

**Sources:** [native protocol requirement and pinned version](../../../minimega-experiments/README.md#41-native-cc-is-new-work); [control oracle](../../../minimega-experiments/EXPERIMENTS.md#2-control-plane); [native protocol and smoke acceptance criteria](../../../minimega-experiments/VERIFICATION.md#2-acceptance-matrix); reusable guest logic at `sys/src/libstd_r9/examples/r9-cc/`; pinned minimega `cmd/miniccc/dial.go` and `internal/ron/{message,command,file,server}.go` at commit `3284a63ba8f1486c46a88be06f8abb3fc7d15d53`.
