# WP7 documentation swarm — disjoint page assignments

All writers read `.planning/CANONICAL-MESH-RBAC-CONTRACT.md`, final source, and regenerated
vectors/tests. Follow plan WP7: explanation-first prose, no planning shorthand dependency,
final canonical names/bytes/limits/commands only, accurate evidence boundaries, update
`Verified against` only after verification, remove legacy/v2 comparisons and opt-in
instructions. Do not edit code/tests/fixtures. Keep links valid and anchors intact.

- Group A (identity/credential): `docs/mesh/identity-and-credential-formats.md`
  (primary); coordinate `ds/IDSET64.md` (technical contract already updated in WP1; only
  cross-check prose/links, no byte changes).
- Group B (discovery/domains/CPU/installer): `docs/mesh/discovery-and-enrollment.md`,
  `docs/mesh/domains-and-domctl.md`, `docs/mesh/cpu-service.md`,
  `docs/r9-mesh-service-discovery.md` (active spec or historical disposition per plan),
  `docs/installer/mesh-enrollment-and-r9term.md`, `docs/installer/README.md`,
  `docs/installer/acceptance.md` (guided canonical flow/commands; keep hardware evidence
  pending), `docs/r9-inst-cmd-design.md` (pseudocode only; do not claim inst/src/discovery.rs).
- Group C (RBAC/Roads/telemetry/storage/rc): `docs/mesh/rbac-and-quotas.md`,
  `docs/mesh/roads.md`, `docs/mesh/telemetry-and-meshviz.md` (in-scope RBAC reference only),
  `docs/storage/fossil-and-venti.md`, `docs/userland/rc.md`.
- Group D (9P/architecture/desktop/testing/security):
  `docs/protocols/9p2000-aead.md`, `docs/architecture/data-structures.md`,
  `docs/architecture/live-process-migration.md`, `docs/architecture/security.md`,
  `docs/desktop/applications-and-terminal.md`,
  `docs/development/testing-and-ci.md`, `docs/certified-sessions.md` (if present).
- Group E (reference/guide): `docs/reference/decisions.md`, `docs/reference/glossary.md`,
  `docs/reference/source-map.md`, `docs/reference/status-and-roadmap.md`,
  `docs/development/documentation.md`, `docs/development/self-hosting.md` (planning
  shorthand only; preserve technical content).
- Group F (minimega conformance): `docs/experiments/minimega/**` all README/suite pages,
  especially `suites/discovery.md`, `permissions-isolation.md`, `cpusrv.md`, `control.md`,
  `migration-*.md`, `telemetry.md`, `fleet.md`.
- Group G (history 1): `docs/history/events/identity-enrollment-migration.md`,
  `distributed-mesh.md`, `mesh-telemetry.md`, `minimega-experiments.md`,
  `physical-hardware.md`, `v3-foundations.md`.
- Group H (history 2): `docs/history/events/aead-resilience.md`,
  `appearance-ornaments.md`, `declarative-desktop-launch.md`, `early-smp-memory.md`,
  `libstd-elf64-factotum.md`, `memory-reclaim.md`, `modern-shell-desktop.md`,
  `smp-scale-out.md`, `storage-engine-root.md`.
- Group I (history 3): `docs/history/timeline.md`,
  `docs/history/events/track-p-harvey-retirement.md`,
  `docs/history/events/post-retirement-audit.md`,
  `docs/history/events/legacy-v1-boot-revival.md`.
- Group J: `HowItWorks.md` (final identity, discovery, RBAC, mount/CPU, migration passages;
  remove planning/legacy organization; stay standalone).
- Group K: terminology checker validation/integration (`tools/check-docs-terminology.py`,
  workflow, fixtures/tests) and final scan triage; group A–J fix their own findings.

Baseline findings file: `.planning/wp0/terminology-baseline.txt`.
