# Post-retirement audit: correctness, pruning, comments, and truth-source sync

> **Status:** Complete historical audit event; residual ledger entries and venue limits remain visible.
> **Planning:** imported 2026-12-14; execution 2026-12-14 to 2026-12-15.
> **Milestone boundary:** six work plans covering baseline checks, bug/correctness review, dead-code pruning, comment cleanup, and documentation sync.
> **Verified against:** `ad074146..79513238` and the closing summary, with later #27–#29 fixes noted.

## Driving plan and event boundary

After Harvey's in-repo removal, the project audited the resulting tree rather than treating deletion as proof of health. The work proceeded from mechanical baselines through blast-radius-ordered bug review, retired-scaffolding removal, strictly comment-only cleanup, and synchronization of safety and architecture truth sources.

## Execution and actual outcome

- Established the baseline with `check`, clippy, test, ureg/rfork checks, license audit, `retire-check --strict` 5/5, 1,280 Miri runs, and 58/58 live smoke stages.
- Reviewed kernel and userland in tiers: architecture/VM/unsafe floor, VFS/lifecycle, mesh/devmnt, security daemons, storage, shell, CLI, GUI, and host tools. The first review pass landed 45 commits; the second landed 41 subagent commits plus four integration fixes.
- Removed dead code, unused imports, no-op allowances, and retired bring-up shims in 12 commits across four disjoint merges.
- Performed comment-only cleanup across 431 files (−13,307/+4,482 comment lines), removing stale progress-diary prose while retaining safety, lock-rank, wire, and hardware invariants.
- Reconciled `UNSAFE-AUDIT.md` mechanically (1,190 files, 125 paths with sites, 1,332 sites, 1,468 keywords), updated `HowItWorks.md`, README, and WINDOWS, and rebuilt the knowledge graph at `79513238`.
- Closed with `check`, clippy, 3,187 test passes and ARM64 QEMU smoke. The three comment-cleanup follow-ups, #27–#29, were subsequently fixed in `a0082d1d`, `8c748a77`, and `38c8720b`.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Mechanical gates, license/retirement checks, targeted suites, 3,187 passes | x86_64 host tests were not run on the Darwin arm64 venue. |
| QEMU aarch64 | 58/58 smoke and ARM64 QEMU smoke at `34ec05da` | This is not a fresh full-matrix verification of every edited subsystem. |
| QEMU x86_64 | Cross-checks where available; no equivalent live sweep claimed | The kstack #27 fix's runtime pass awaited x86_64 host/CI. |
| Minimega | None | No multi-node regression matrix was part of the audit close. |
| Physical | None | No hardware validation. |
| Integration | `ad074146..79513238`, 116 non-merge commits | The close says local main/not pushed at that time; later integration must be judged separately. |

The audit did not declare the ledger empty. WINDOWS #2, #4, and #10 remained open process deviations, while #25 remained waived with its eight-way closure pending. The closing summary's #27–#29 items were fixed afterward and the ledger records those fixes rather than erasing them.

## Deferrals and superseding decisions

- The full HVF and x86_64 symmetric verification obligations remained outside this audit. A comment/correctness sweep is not a replacement for scale-out or physical evidence.
- `riscv64` was explicitly excluded from the audit's gate set at that point; later RV2 work is a separate event.
- The audit synchronized documentation to the tree then current. Later AEAD, desktop, telemetry, and hardware work requires fresh truth-source updates rather than treating this snapshot as final forever.

## Current documentation

- [Security and safety boundary](../../architecture/security.md)
- [Testing and CI](../../development/testing-and-ci.md)
- [Current status and roadmap](../../reference/status-and-roadmap.md)
- [Documentation guide](../../development/documentation.md)

## Original records

- [Audit closing summary](../../../.planning/phases/18-post-retirement-audit-dead-code-and-comment-cleanup/18-SUMMARY.md)
- [Audit plan index and execution topology](../../../.planning/phases/18-post-retirement-audit-dead-code-and-comment-cleanup/18-PLAN-INDEX.md)
- [Project state record](../../../.planning/STATE.md)
- [WINDOWS deviation ledger](../../../.planning/WINDOWS.md)
