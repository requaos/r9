# Minimega experiment suites

> **Status:** Planning only. No experiment in this catalog has been implemented or executed on minimega, and no flow on these pages is evidence of a pass.
> **Reference baseline:** canonical `R9BEACON`, `R9RBAC\0\0`, credential, CRL, and telemetry source and wire contracts, plus the current host fixtures, as of 2026-12-28. Host tests, standalone QEMU gates, physical results, and minimega runs are separate evidence classes.
> **Scope:** The 67 accepted functional experiment IDs plus `control.native-cc`. A separate minimega bring-up is ongoing in other worktrees; its implementation and results are deliberately not included in this baseline.

These pages turn the [canonical experiment catalog](../../minimega-experiments/EXPERIMENTS.md) into readable, suite-oriented test designs. The [harness architecture](../../minimega-experiments/README.md) and [verification ledger](../../minimega-experiments/VERIFICATION.md) remain authoritative for implementation and evidence. Every sequence diagram in the suite pages is a **proposed, unexecuted flow**, not a description of current behavior.

## Cluster profiles

The canonical superset contains 13 nodes: `da01`, `fossil01`, `venti01..03`, `cpu01..06`, and `term01..02`. An experiment launches only the nodes it needs. Solid lines below represent proposed mesh connectivity; the diagram does not claim that this topology has been rendered or booted.

```mermaid
flowchart LR
  DA[da01<br/>domain authority]
  FS[fossil01<br/>storage and domain records]
  V1[venti01]
  V2[venti02]
  V3[venti03]
  CPU1[cpu01]
  CPU2[cpu02]
  CPU3[cpu03]
  CPU4[cpu04]
  CPU5[cpu05]
  CPU6[cpu06]
  T1[term01]
  T2[term02]
  DA --- FS
  FS --- V1
  FS --- V2
  FS --- V3
  DA --- CPU1
  DA --- CPU2
  DA --- CPU3
  DA --- CPU4
  DA --- CPU5
  DA --- CPU6
  CPU1 --- T1
  CPU2 --- T2
```

The named **12-node compatibility profile** is the original fleet gate: `da01`, `fossil01`, `venti01..03`, `cpu01..05`, and `term01..02`; it omits `cpu06`. The canonical 13-node profile adds `cpu06`. `fleet.declarative-join-rollback` uses the declared 13-node profile and may additionally run the 12-node profile as a separate attempt, never as a second experiment ID. Other profiles, including the four-node discovery relay, are explicit subsets rather than alternative cluster identities. The older `tools/perm-suites/cluster_topology.mm` draft also has 12 nodes but includes `cpu01..06` and only `term01`; that is a different historical permission-suite profile, not the fleet compatibility profile.

Every run must use an isolated minimega namespace and unique writable disks. Setup and teardown must not use global `clear all`, and a rendered plan must make the selected profile and node subset visible.

## Guest control: native RON/gob, not private r9-cc framing

Minimega experiments must use native minimega `cc`: a guest-initiated RON handshake followed by Go-gob command, file, and response messages compatible with pinned minimega commit `3284a63ba8f1486c46a88be06f8abb3fc7d15d53`. The reusable guest logic under `sys/src/libstd_r9/examples/r9-cc/` does **not** establish that compatibility by itself.

The existing NDJSON and 20-byte `MMCC` framings are private r9-cc protocols for standalone QEMU harnesses. They are not native minimega RON/gob, and renaming a port or framing cannot make them so. Native safe-Rust transport and live interoperability are prerequisites; private r9-cc remains outside the minimega evidence path. See the [protocol baseline](../../minimega-experiments/README.md#41-native-cc-is-new-work) and [`control.native-cc`](suites/control.md#controlnative-cc).

## Suite catalog

`all` means every accepted functional experiment after the control gate has passed. Benchmarks attach to experiments but aggregate separately. The counts below total 67 functional IDs plus one control ID.

| Suite | IDs | Contents |
|---|---:|---|
| [`control`](suites/control.md) | 1 | Native RON/gob interoperability and command/file lifecycle |
| [`permissions.sharing`](suites/permissions-sharing.md) | 5 | Pair/team ACLs, policy reload, leadership, dynamic groups |
| [`permissions.leases`](suites/permissions-leases.md) | 4 | Cohorts, fencing, capabilities, anti-splicing/replay |
| [`permissions.federation`](suites/permissions-federation.md) | 5 | Partner mapping, revocation, domain separation |
| [`permissions.isolation`](suites/permissions-isolation.md) | 2 | MMU/namespace isolation and BulkPage paging |
| [`permissions.messaging`](suites/permissions-messaging.md) | 7 | Mail/chat ACLs, live policy, privacy, dual views |
| [`permissions.authority`](suites/permissions-authority.md) | 3 | Delegated issuance, non-escalation, emergency revocation |
| [`discovery`](suites/discovery.md) | 9 | Wire format, relay, Noise, health, CRL, reaping, roaming |
| [`migration.proc`](suites/migration-proc.md) | 5 | Process live swap, negative security, rollback, rekey, drain |
| [`migration.gpu`](suites/migration-gpu.md) | 2 | Inference-stage and graphical rio migration |
| [`migration.vm`](suites/migration-vm.md) | 1 | Running r9SL microVM migration |
| [`cpusrv`](suites/cpusrv.md) | 3 | Cutover/devdraw, admission, ancestral revocation |
| [`domctl-rbac`](suites/domctl-rbac.md) | 7 | Signed RBAC publication and evaluation semantics |
| [`roadssrv`](suites/roadssrv.md) | 3 | FROST issuance, cheater detection, PoP lifecycle |
| [`gpui`](suites/gpui.md) | 5 | Venus, remote rio, revocation, chat, unified desktop |
| [`fleet`](suites/fleet.md) | 1 | Declarative joins and watchdog rollback |
| [`vm`](suites/vm.md) | 1 | Stationary multi-node r9SL windows |
| [`inference`](suites/inference.md) | 1 | Two-node pipeline and reference/scaling checks |
| [`telemetry`](suites/telemetry.md) | 3 | Quiescence, live requota, sustained load |

The live-swap, inference-stage, and microVM migration entries each have one catalog ID. Earlier design-note gate aliases do not add IDs, and no other experiments are grouped or collapsed.

## Evidence gates

Host tests, standalone QEMU results, physical results, native-`cc` results, minimega functional results, and benchmarks are different evidence classes. In particular, native `cc` proves only the control transport, and a benchmark cannot prove a functional oracle. The current value of every gate below is **pending**.

| Gate | Required evidence before a claim can advance |
|---|---|
| Registry and contracts | Register all 68 IDs once, with nonempty suites, collision checks, and no apps for retired definitions. |
| Native protocol | Pass RON/gob golden, malformed/version, command, file, and response host tests. |
| Topology and images | Render both architectures with unique disks, native backchannel, reproducible images, and isolated cleanup. |
| Nix surface | Evaluate every individual, `-2x`, suite, and plan app; reject missing or empty selections. |
| Native `cc` smoke | Run `control.native-cc` twice on native aarch64 and twice on native x86_64 against actual minimega. |
| Permission vertical slice | Run `perm.pair-share` twice on each native target through native `vm cc`. |
| Discovery vertical slice | Run `disc.relay-flood` twice on each native target on the four-node topology. |
| Core suites | Obtain the permissions, discovery, cpusrv, domctl-rbac, and roadssrv functional matrix. |
| Migration | Execute the live-swap, both negative-security halves, actual CRL rollback, real rekey and graphical drivers, mandatory microVM migration, and both live-swap packet-capture checks. |
| Advanced suites | Obtain GPUI, fleet, VM, inference, and telemetry evidence, or record named owner-approved blockers without pass claims. |
| Repetition and matrix | Obtain two fresh consecutive GREEN attempts per supported experiment on each native target; aggregate every suite failure. |
| Benchmarks | Report original targets and measured distributions separately, with venue identity and an approved budget where required. |
| Documentation and hygiene | Reconcile docs with actual evidence, replace scattered drivers with registry links, and retain only intended changes/artifacts. |

A required capability that is absent—native `cc`, a target architecture, Venus, nested r9SL, `/dev/vm/clone`, packet capture, or network-fault injection—is a named failure, not a skip. Each attempt must retain its plan, logs, native-`cc` responses, serial output, captures where required, guest results, and structured verdict under `target/minimega/<experiment>/<run-id>/`. Empty, partial, unsupported, or skipped selections cannot be GREEN.

## Functional verdicts versus benchmarks

Functional assertions block acceptance. Timing, FPS, throughput, pause/freeze, rollback, and percentile targets remain **specification benchmarks** until an approved venue budget makes a particular target blocking. Benchmark misses and functional failures are reported independently, with host architecture and resource budget attached. Examples include migration freeze/pause targets, GPUI frame rates, fleet rollback time, telemetry convergence, and VM frame time.

## Retired, superseded, duplicate, and non-ID definitions

These entries belong in retirement metadata and must not generate apps:

| Definition | Disposition |
|---|---|
| Symmetric Curly/Larry team append | Superseded by `perm.team-explicit-deny`; explicit principal deny is the only team-write variant. |
| Unsigned `/adm/users` group leadership and literal `not group leader` error | Superseded by signed `R9RBAC\0\0` mutation and `Eperm` in `perm.group-leadership-rbac`. |
| Reused group ID for `pair_lm` | Invalid collision with `pair_ab`; `perm.dynamic-group-pair-lm` uses a distinct full-width GID and signed group set. |
| Sibling-memory cryptographic partitioning | Retired with software RAM encryption. |
| Read-only-base PKEY/WRPKRU enforcement | Retired with the PKEY design. |
| Standalone nine-node `r9mig` topology | Superseded by the unified mesh topology. |
| Earlier migration gate aliases | Do not add separate experiments; use the catalog IDs. |
| Duplicated fleet gate prose in older design notes | One fleet scenario with explicit topology profiles. |
| GPUI chat privacy versus mesh chat privacy | Distinct IDs: GPUI adds Markdown rendering and namespace containment; mesh keeps base mail/chat privacy. |
| Inference-stage migration versus distributed inference | Distinct: migration continuity versus stationary pipeline and scaling. |
| MicroVM migration versus stationary cluster windows | Distinct: migration continuity versus stationary window creation. |
| CPU-service ancestral revocation versus mesh ancestral revocation | Distinct: the CPU-service experiment additionally checks child kill and lane-key teardown. |
| Discovery initial registration | Required setup assertion for multi-node discovery, not an ID. |
| Telemetry renderer/backend bullets | Assertions within telemetry experiments, not independent fleet IDs. |

Planning requirement labels are not experiment IDs. The dotted IDs in the catalog are authoritative.
