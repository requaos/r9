# Unified Minimega Experiment Harness

**Status:** M1 infrastructure integrated; M2.1 native `cc` smoke C-GREEN twice on aarch64 and blocked on x86_64 by `venue_missing:x86_64-native`; M2.2/M2.3 probes fail closed on named prerequisites; M3–M6 not started
**Date:** 2026-12-27
**Experiment catalog:** [EXPERIMENTS.md](EXPERIMENTS.md)
**Concurrent execution:** [EXECUTION.md](EXECUTION.md)
**Acceptance ledger:** [VERIFICATION.md](VERIFICATION.md)
**Orchestrator prompt:** [HANDOFF.md](HANDOFF.md)

## 1. Objective

Convert every accepted minimega scenario currently described across the design documents into one executable, centrally registered harness. Each experiment must:

- have a stable ID and one canonical definition under `gates/minimega/experiments/`;
- generate a concrete minimega `.mm` topology and required guest images;
- be individually invocable through Nix on each supported native target architecture;
- belong to one or more explicitly named suites, also invocable through Nix;
- use native minimega `cc` for guest commands, files, background work, and results;
- fail closed on missing capabilities or unexecuted required legs;
- preserve functional correctness separately from host-sensitive performance benchmarks; and
- emit reproducible logs, responses, captures, and structured verdicts.

The initial catalog contains **67 accepted experiment IDs plus the native-`cc` infrastructure gate**. It records source variants and superseded definitions without double-counting them.

## 2. Locked decisions

| Decision | Resolution |
|---|---|
| Cluster shape | One canonical 13-node superset: `da01`, `fossil01`, `venti01..03`, `cpu01..06`, `term01..02`. Experiments launch only required nodes. A named 12-node compatibility profile remains available where a source gate explicitly requires it. |
| Nix interface | Generate per-experiment and per-suite apps plus one `mm` router, `mm-list`, `mm-doctor`, and dry-run/plan output. |
| Team writes | Current explicit-deny behavior wins. Do not codify the older symmetric Curly-write variant. |
| Group leadership | Test leader-only signed RBAC mutation and non-leader `Eperm`; do not require legacy `/adm/users` behavior or its literal error string. |
| Dynamic Larry+Moe group | Allocate `pair_lm = 0x0040`; preserve `pair_ab = 0x0004`. |
| Performance | Functional assertions block. Documented timing/FPS/throughput targets are recorded as specification benchmarks and become blocking only under an approved venue budget. |
| Guest control | Implement and use native minimega `cc`; private NDJSON/MMCC remains available only to standalone QEMU harnesses. |
| Execution isolation | Use per-run minimega namespaces and unique writable disks. Never use global `clear all` for experiment setup or teardown. |
| Required legs | No silent skip. Missing `/dev/vm/clone`, Venus, native `cc`, a target architecture, or another required capability produces a named failure. |

## 3. Source-of-truth order

1. This package and its locked decisions.
2. [EXPERIMENTS.md](EXPERIMENTS.md) for scenario identity, grouping, and functional oracles.
3. [EXECUTION.md](EXECUTION.md) for dependencies and exclusive ownership.
4. [VERIFICATION.md](VERIFICATION.md) for evidence and completion.
5. Current production code and signed wire/format contracts.
6. The referenced design documents for rationale and original thresholds.

The long-form documents are references, not executable truth. Their example scripts are incomplete and must not be copied as umbrella proof. In particular, the M8 driver omits required scenarios and can skip C7; the permission scripts do not implement their full matrices; and several prose gate counts differ from the actual test functions.

## 4. Critical baseline findings

### 4.1 Native `cc` is new work

`sys/src/libstd_r9/examples/r9-cc/` already provides reusable command execution, background processes, staging, and reconnect logic. Its NDJSON and 20-byte `MMCC` framings are r9-private, however. The pinned minimega expects a guest-initiated RON handshake followed by Go-gob messages. Renaming the existing framing or port does not provide native `vm cc` compatibility.

The protocol reference is minimega commit `3284a63ba8f1486c46a88be06f8abb3fc7d15d53`, especially `cmd/miniccc/dial.go` and `internal/ron/{message,command,file,server}.go` at that commit. Pin compatibility tests to that version; do not silently substitute a newer upstream protocol.

The implementation must add safe-Rust RON/gob transport, native command/file/response semantics, and live interoperability tests against minimega. Existing private protocols remain for non-minimega QEMU use.

### 4.2 The existing topology is a draft

`tools/perm-suites/cluster_topology.mm` is not executable unchanged:

- it hardcodes q35 and unavailable image names;
- it has no working native-`cc` configuration;
- it hand-adds NICs alongside `vm config net`;
- it assigns one writable arena path to all three Venti VMs; and
- it assumes host paths and resources that are not portable.

Treat it as topology data only. Generate final `.mm` files from the existing Nix launch/image planner with unique per-node disks and per-run namespaces.

### 4.3 Image and runner gaps

There is no implemented unified minimega runner or `xtask cc-exec/cc-put/test-mig` command. The similar commands in M8 are design examples. Reuse `nix/launch/plan.nix`, `nix/launch/image.nix`, and the existing artifact composition rather than creating a second image ecosystem.

Guest images must deliberately include `dev_vport`, `r9-cc`, writable `/tmp`, and `services.ccAgent.enable = "always"`.

### 4.4 Venue and resource limits

Native minimega/KVM targets run on matching native architecture venues; do not claim cross-architecture execution from an incompatible host. Both target architectures are required across the venue matrix, not necessarily on every machine.

The draft full cluster totals roughly 26 vCPUs and 26 GiB guest RAM before host overhead. The default 4-CPU/8-GiB Lima venue is insufficient. Minimal experiments launch node subsets; full-cluster runs require an explicitly sized venue.

Venus/GPU, nested r9SL, packet capture, and network-fault capabilities are independent preflight checks. Unsupported capabilities never turn into passes.

## 5. Target tree

```text
gates/minimega/
  registry.nix
  suites.nix
  retired.nix
  topologies/
    mesh-13.nix
    mesh-12.nix
    relay-4.nix
  mm/
  runner/
  schema/                   # Versioned result, runner CLI, and rendered-plan contracts
  guest/
  fixtures/
  experiments/
    control/
    permissions/
    discovery/
    migration/
    cpusrv/
    domctl-rbac/
    roadssrv/
    gpui/
    fleet/
    vm/
    inference/
    telemetry/
  apps.nix
  tests/
```

Each experiment directory contains `experiment.nix`, host coordination, guest assertions, and optional topology additions. Production `r9-cc` remains in its existing userland location. Shared guest APIs and fixtures land before dependent experiment drivers.

`retired.nix` records superseded scenarios and reasons without generating apps. Markdown documents link to registry IDs; they do not define parallel experiment implementations.

## 6. Nix interface

IDs use dotted form in the registry and router. Their app names replace dots with hyphens.

```sh
nix run .#mm-list
nix run .#mm-doctor -- --arch aarch64

nix run .#mm-perm-pair-share -- --arch aarch64
nix run .#mm-perm-pair-share-2x -- --arch aarch64

nix run .#mm-suite-permissions-sharing -- --arch x86_64
nix run .#mm-suite-migration-2x -- --arch x86_64

nix run .#mm -- run perm.pair-share --arch aarch64
nix run .#mm -- suite migration --arch x86_64
```

Generate `mm-<experiment>`, `mm-<experiment>-2x`, `mm-suite-<suite>`, and `mm-suite-<suite>-2x`. A normal app performs one fresh attempt; a `-2x` app requires two fresh consecutive GREEN attempts. Suite execution is serial initially and aggregates every failure.

Live experiments are apps, not sandboxed Nix checks. Checks cover registry/schema validation, protocol golden tests, app generation, and rendered-plan/dry-run validation.

## 7. Registry contract

Every entry declares:

- stable ID, title, suite membership, and source references;
- functional assertions and required artifacts;
- target architectures and venue capabilities;
- required nodes, images, fixtures, and dependencies;
- timeout, cleanup, and repeat policy;
- benchmark metrics and original specification thresholds;
- implementation status: `defined`, `runnable`, `green`, or explicitly `blocked` with a named production dependency; and
- supersession/retirement metadata where relevant.

Unknown suite members, duplicate IDs, empty suites, missing files, unsupported selections, and zero-test legs fail evaluation or execution.

## 8. Execution strategy

The dependency summary is:

```text
Registry/contracts + native RON/gob + topology/image backend + Nix generator
  -> native cc smoke on both architectures
  -> permission and discovery vertical slices on both architectures
  -> concurrent core scenario conversion
  -> migration / GPUI / VM / inference / fleet / telemetry
  -> full suite repeat evidence and documentation reconciliation
```

Use one integration worktree and two worker worktrees at most, with multiple subagents inside them only on disjoint files. Native `cc` and the vertical slices block broad live-scenario conversion. See [EXECUTION.md](EXECUTION.md) for the task DAG and ownership matrix.

## 9. Completion meaning

The harness is not complete merely because every registry entry has a file or Nix app. Completion requires:

- native `cc` interoperability on both architectures;
- every accepted experiment defined once and exposed through Nix;
- every suite nonempty and invocable;
- all functional scenarios GREEN twice on each supported native target, or an explicit owner-approved production blocker recorded without a pass claim;
- no skipped required leg or empty success marker;
- benchmark results reported separately from functional verdicts;
- evidence retained per attempt; and
- scattered example drivers replaced by links to the canonical registry.
