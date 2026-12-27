# Mesh Telemetry, RBAC, R9MS, and Meshviz

**Status:** M0–M5 host program landed; M6.1 aarch64 two-node QEMU telemetry/RBAC/meshviz gate passed twice (owner/auditor/denied personas, live R9MS probe, signed policy seq 1→2 reload on one held sealed session); live relay deadline deduction, live factotum identity/signed stats-policy wiring, M6.2 host stress/performance measurements, meshviz QEMU probe/window modes, and image/desktop registration landed. M6 follow-up adds a two-hop relay-chain deadline test, production `r9-infer --serve` capability/scope/fail-closed CLI coverage, the live aarch64 QEMU discovery/roaming/rebind gate passing twice, 1000-probe meshviz `--probe-soak` runs, and host network-overhead percentile budgets (§11). Symmetric x86_64 QEMU execution needs an x86_64-linux venue; full QEMU shaping/security-flood/quiescence/desktop-display evidence, optional fleet/minimega, and M7 physical/scope gates remain pending. See [VERIFICATION.md](VERIFICATION.md).

This folder contains one coordinated program for lock-free mesh telemetry, RBAC feedback/congestion control, the R9MS record and four-class inspector, and native `meshviz`.

## Execution package

| Document | Purpose |
|---|---|
| [mesh-telemetry-implementation-plan.md](mesh-telemetry-implementation-plan.md) | Authoritative architecture, M0 contract corrections, component contracts, phases, and completion criteria |
| [EXECUTION.md](EXECUTION.md) | Dependency DAG, 33 tasks, exclusive file ownership, concurrent agent assignments, integration protocol, and stop conditions |
| [HANDOFF.md](HANDOFF.md) | Single self-contained prompt for an orchestrator executing all tracks in an isolated worktree |
| [VERIFICATION.md](VERIFICATION.md) | Host/device/QEMU/fleet/physical evidence matrix, exact commands, performance measurements, and phase ledger |

## Subsystem references

1. [Lock-Free Mesh Connection Telemetry & `meshviz` GPUI Visualizer](<Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md>)
2. [RBAC Feedback-Driven Rate Limiting & Congestion Control](<Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md>)
3. [`R9MS` Telemetry Record & Four-Class RBAC Multiplier Exposition](<Plan r9 R9MS Telemetry Record & Four-Class RBAC Multiplier Exposition.md>)

These documents preserve the detailed design rationale and reference algorithms. Their source excerpts are not paste-ready. Current code and the unified M0 contract supersede obsolete paths and APIs, including `sys/src/cmd`, `OMODE_BINARY`, `gpui-kit`, `fs_aead`, occupied policy section `0x05`, lossy 32-bit rule payloads, Q8 floor arithmetic, and synchronous pacing.

The standalone [Rio Living Window Ornaments implementation package](../rio-living-window-ornaments/README.md) remains outside this folder.

## Target architecture

- Race-safe bounded rate ring and coherent shared fixed-point feedback.
- Versioned quantitative `r9-rbac` policy, canonical nixcfg/domctl administration, verified identity, bounded GCRA meters, and deferred exact-once enforcement.
- Strict R9CS/R9MS codecs, compound OBIN, volatile/deadline transport, stable authorized snapshots, and four-class inspector provenance.
- A bounded single-flight collector with actual-byte budgets, dynamic lifecycle, and immediate quiescence cancellation.
- Native `r9-gpui` meshviz using bounded monochrome coverage sprites and shared presenter atlases; every scheduled frame is complete and presented once through `R9Window::draw_frame`.
- Route recovery and scoped public-inference controls without priority bypass, model downloads, or GPUI/display guardrail leakage.

## Concurrent execution and evidence

Use one isolated integration worktree plus at most two workers: kernel/protocol/RBAC and userland/meshviz. Specification, configuration, packaging, gates, merges, and evidence remain with the integration lead. Exclusive file ownership allows many agents to work concurrently without shared-file races.

M0 freezes policy/wire/concurrency/rendering contracts before production implementation. Fixture-based UI and independent policy/ring work then proceed in parallel with transport and enforcement. Host, device/packet, symmetric QEMU, optional fleet, and authorized physical evidence are separate gates. Mali remains fail-closed without a real backend, and Raspberry Pi/V3D remains scope-pending without explicit owner approval.

To execute all tracks, give the orchestrator [HANDOFF.md](HANDOFF.md). No production implementation, push, unapproved format change, physical-scope expansion, or unrelated worktree cleanup is authorized implicitly by this planning package.
