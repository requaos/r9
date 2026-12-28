# Mesh telemetry: R9MS, RBAC quotas, meshviz, relay, and scoped inference

> **Status:** Partial; the host-side telemetry, RBAC-quota, and meshviz implementation and selected aarch64 QEMU evidence landed, while symmetric x86_64, full shaping/quiescence, fleet, and physical gates remain open.
> **Planning:** 2026-12-26; execution 2026-12-26 to 2026-12-27.
> **Milestone boundary:** telemetry/RBAC/meshviz host implementation with follow-up live gates, not a completed fleet program.
> **Verified against:** the telemetry verification ledger's aarch64 two-node gate and host stress measurements through `b9b4536a`, `8484118a`, and `83afeeea`.

## Driving plan and event boundary

The telemetry program made congestion and policy visible without creating an unauthenticated control channel. It joined bounded rate rings, shared GCRA feedback, versioned RBAC quotas, strict R9CS/R9MS/R9CF codecs, a live `#m` namespace, sealed compound probes, meshviz, route scoring, and capability-scoped inference. Functional correctness and benchmarks are separate evidence classes.

## Execution and actual outcome

- Implemented bounded rate ring, shared feedback/coherent cache/GCRA, the then-current versioned RBAC quota format with its policy lattice and full-`u64` fencing, deterministic domctl quota compilation/CST/explain, and canonical Nix/Rust schema parity ([RBAC stacked ACL specification](../../r9-rbac-stacked-acl-spec.md)).
- Added verified export identity and quota metadata, bounded admission, deferred exact-once pacing/flush/credit/rebase, short-read rollback, and production monotonic clocks.
- Exposed `/net/mesh` stats/feedback with nonconflicting QIDs, owner/auditor/deny/provider/anon/system filtering, stable snapshots, volatile binary/text reads, and current shaping.
- Added compound OBIN/volatility/deadline support, authenticated RX/TX/RTT/byte-inflight telemetry, relay deadline deduction/expiry, and a two-hop test proving 1000 ms becomes 500 ms at origin and second-hop expiry never reaches the VFS.
- Built sealed probe and live collector with active cancellation, retransmission/timer suppression, actual wire-byte accounting, and post-ack zero-emission checks.
- Built interactive meshviz with coverage sprites, inspector/provenance, quiescence/lifecycle, complete scenes, one `R9Window::draw_frame`, route scoring, and packaging.
- Added capability-bound inference VFS and production `--serve` coverage: real RemoteLlm attach/session creation, ExportedGpu denial, and missing/tampered/wrong-key fail-closed behavior.
- Passed the aarch64 two-node telemetry/RBAC gate twice: owner/auditor/denied personas and signed policy sequence 1→2 reload on one held sealed session. A separate discovery/roaming/rebind gate passed twice with fresh Noise reclaim-token refresh and one ctl write.
- Ran `meshviz --probe-soak --probes 1000` twice on that gate: 1000/1000 OK, `policy_seq=2`, 465 bytes/probe, 945/919 probes/s, and zero close bytes. Host stress added network-overhead percentiles.

The desktop image built and booted but stopped before the desktop meshviz window checks at a pre-existing font-fixture expectation (the test expected `tiny-primary.ttf`, which is absent from the current generated Nerd-Font set; see the [telemetry verification ledger](../../mesh-telemetry/VERIFICATION.md)). That is not reported as a meshviz desktop pass.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Codec/lattice/quota/namespace/collector/UI/inference suites, stress and repeat checks | Several acceptance checks remain partial by design; no universal timing or FPS claim. |
| QEMU aarch64 | Two-node telemetry/RBAC twice, discovery/rebind twice, and 1000-probe soak twice | Does not prove throttled shaping at the Q≥2.2 target, security-flood isolation, collector quiescence, or physical display. |
| QEMU x86_64 | `boot-r9-mesh-telemetry-x64` registered | Not run; requires x86_64-linux. |
| Minimega | Optional future venue only | No fleet/minimega evidence exists. |
| Physical | None | No network hardware, Orange Pi display, Mali, V3D, Venus, or second-board evidence. |
| Integration | Integrated host stress measurements and the aarch64 two-node gate through `b9b4536a`, plus follow-up records | Desktop meshviz window checks were not reached; full-gate native x64/fleet execution remains pending. |

The follow-up fixes were substantive: heap-backed meter tables and boxed sessions removed large kernel stack frames, canonical role-quota joins were corrected, named replies gained capability tokens, and transport rebind now requires a fresh capability token. These changes are included in the evidence, not treated as mere telemetry cosmetics.

## Deferrals and superseding decisions

- Symmetric x86_64 QEMU, throttled shaping/authenticated-drop, security-flood isolation, collector quiescence, desktop window execution, optional fleet, exported-GPU hardware, and remaining physical and scope-gated acceptance gates remain open.
- The telemetry work preserved the earlier RBAC policy header and added quota sections 6 and 7 to it while section `0x05` remained the index arena ([RBAC stacked ACL specification](../../r9-rbac-stacked-acl-spec.md)). Policy generations used full `u64` internally; the wire FidHandle remained eight bytes.
- RBAC policy mutation and identity revocation are different operations. A role update does not mint certificates or add serials to CRLs.
- `r9-infer` never uses unauthenticated `uname` to select identity, and inference guardrails do not alter GPUI presentation.
- Benchmarks are venue-identified measurements, not portable functional thresholds.

## Current documentation

- [Mesh telemetry and meshviz](../../mesh/telemetry-and-meshviz.md)
- [RBAC and quota policies](../../mesh/rbac-and-quotas.md)
- [9P2000.aead protocol](../../protocols/9p2000-aead.md)
- [Virtualization and distributed inference](../../architecture/virtualization-and-inference.md)
- [Minimega experiment catalog](../../experiments/minimega/README.md)

## Original records

- [Telemetry verification ledger](../../mesh-telemetry/VERIFICATION.md)
- [Telemetry execution matrix](../../mesh-telemetry/EXECUTION.md)
- [Telemetry implementation plan](../../mesh-telemetry/mesh-telemetry-implementation-plan.md)
- [RBAC stacked ACL specification](../../r9-rbac-stacked-acl-spec.md)
- [Current status and roadmap](../../reference/status-and-roadmap.md)
