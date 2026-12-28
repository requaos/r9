# Minimega experiments: native cc on aarch64, vertical-slice owner review not passed

> **Status:** Partial and unmerged; experiment-harness infrastructure and aarch64 native cc are green, but x86_64 native cc and both vertical slices are not green, and the vertical-slice owner review has not passed.
> **Planning:** 2026-12-27; execution on `feat/minimega-*` branches through 2026-12-27.
> **Milestone boundary:** unified experiment-harness infrastructure and native-cc/vertical-slice validation, not the 67-scenario program.
> **Verified against:** the verification ledger on `feat/minimega-experiments` at `df6263a6` plus later commits through `84f9b01f`; the baseline planning package alone is not current execution evidence.

## Driving plan and event boundary

The unified harness defines 67 accepted experiments plus `control.native-cc`, a canonical 13-node superset and a 12-node compatibility profile. Every experiment needs stable identity, generated topology/images, native minimega `cc`, per-run namespaces/disks, structured verdicts, and two green runs on each supported native architecture. Private NDJSON/MMCC is explicitly not native minimega RON/gob compatibility.

The baseline at `5e2d25a5` was only a planning package. Later `feat/minimega-*` branches contain the actual implementation and verification ledger, so this event distinguishes baseline, unmerged execution, and remaining work.

## Execution and actual outcome

- Implemented registry/schema validation for 68 experiments, 22 suites, 14 retired rows, and four schemas; generated individual/2x/suite/plan apps and `mm`, `mm-list`, and `mm-doctor`.
- Implemented safe-Rust native RON/gob and host command/file/response handling, preserving private protocols separately.
- Added topology/.mm rendering, unique disks, native backchannel, role images with `dev_vport`, `r9-cc`, writable `/tmp`, and `services.ccAgent.enable="always"`, plus owned namespace cleanup with `globalClearUsed=false`.
- Added host runner/evidence lifecycle and frozen guest/fixture API. Registry, guest, runner, venue, CLI, mm, and Nix checks passed.
- `control.native-cc` passed twice on aarch64 at `df6263a6`: RON handshake, foreground/background exec, kill/cancel, 350,000-byte binary transfer, executable-mode checks, response correlation, and reconnect with the same UUID.
- x86_64 native-cc is blocked by `venue_missing:x86_64-native`; no cross-architecture claim is made.
- Initial `perm.pair-share` and `disc.relay-flood` vertical probes failed closed on missing guest/production legs: 9P client/mesh network/mesh identity, node sysname application, and relay hop-limit/duplicate behavior.
- Later commits added relay shim/duplicate/multi-interface support, sysname pre-activation, auxtools/9pcon, per-run credentials/network hooks, authenticated AEAD Fossil and pair-share probes, fresh image digests, and rc/factotum robustness fixes. The registry marks the two probes runnable, not green, and the vertical-slice owner review has not passed.

The latest verification ledger still says fresh AEAD image rebuilds and live acceptance runs are outstanding, and the later core and advanced scenario suites, full matrix, and closeout have not started. That prevents the later implementation commits from being misread as a completed vertical-slice gate.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Registry/schema/guest/runner/venue/CLI/mm checks and r9-cc protocol tests | Host tests do not establish native minimega interoperability by themselves. |
| Native minimega cc | Two fresh aarch64 control runs at `df6263a6` with every required control leg passing | x86_64 is blocked by missing native venue. |
| Minimega functional | Diagnostic `perm.pair-share`/`disc.relay-flood` probes execute and fail closed on named prerequisites | Neither vertical probe has a green functional verdict; the vertical-slice owner review and all later suites remain open. |
| Benchmark | None claimed | No performance or FPS result is promoted into a functional gate. |
| Physical | None | No physical cluster or second architecture venue. |
| Integration | `feat/minimega-experiments` and related branches through `84f9b01f` | Work is unmerged; baseline docs still describe planning only and must be read alongside the branch ledger. |

The probes used a temporary registry override for diagnostics while the tracked registry remained conservative. That is not an umbrella green claim. The later registry change to `runnable` likewise authorizes execution, not completion.

## Deferrals and superseding decisions

- Restore an x86_64-native venue and finish the named production prerequisites for `perm.pair-share` and `disc.relay-flood` before the vertical-slice owner review. Broad conversion of the later core and advanced scenario suites, full matrix, and closeout has not started.
- Fresh AEAD image rebuilds and two consecutive live runs for each vertical slice remain required. Later implementation commits do not substitute for those runs.
- All eight migration scenarios remain pending, including mandatory running-microVM migration, both negative-security cases, actual paused rollback under revocation, and both packet-capture checks for live swap. GPUI, fleet, VM, inference, and telemetry scenarios also remain pending.
- The old symmetric team-write variant is retired; group leadership uses signed RBAC mutation, `pair_lm = 0x0040`, and `pair_ab = 0x0004`.
- Native RON/gob is required for minimega compatibility; private r9-cc NDJSON/MMCC remains standalone-QEMU-only.

## Current documentation

- [Minimega experiment catalog](../../experiments/minimega/README.md)
- [Mesh telemetry and meshviz](../../mesh/telemetry-and-meshviz.md)
- [Current status and roadmap](../../reference/status-and-roadmap.md)
- [Decision record](../../reference/decisions.md)

## Original records

- [Baseline harness planning package](../../minimega-experiments/README.md)
- [Canonical experiment catalog](../../minimega-experiments/EXPERIMENTS.md)
- [Execution matrix](../../minimega-experiments/EXECUTION.md)
- [Current verification ledger on `feat/minimega-experiments`](https://github.com/requaos/r9/blob/feat/minimega-experiments/docs/minimega-experiments/VERIFICATION.md)
- [Native RON/gob implementation commit `a0c5ca75`](https://github.com/requaos/r9/commit/a0c5ca75)
- [Vertical driver integration `a318f643`](https://github.com/requaos/r9/commit/a318f643)
- [Registry runnable update `1f91867a`](https://github.com/requaos/r9/commit/1f91867a077ff58aebea1c2a67fe0c9cbe37d489)
- [Latest branch tip reviewed `84f9b01f`](https://github.com/requaos/r9/commit/84f9b01f)
