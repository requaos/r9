# Phase 6 — Owner Stop 6 (Plan 06-25 certified LIVE_SWAP review)

**Date:** 2027-01-02. **Status: OWNER APPROVED 2027-01-02 — merged to `main` and pushed to `origin/main` at code/evidence head `92d8b693`; `DIST-20` remains OPEN pending the native x86_64 Linux KVM venue.**
**Scope:** Plan `06-25` — production authenticated `migd` authority, production state/outcome hardening, five-guest certified-export live venue, and `DIST-20` disposition.
**Branch:** `fix/06-25-certified-live-swap` in `/Users/neilskinner/code/r9-06-25-closure` (base plan commit `040302ca5094d9b86b6b7f2fd9449dad2dbc7c1d` over `origin/main` `84a1d154`).
**Verified code head:** `33a116326e19d9ca42eb32e7c0a91024ead256d3` (implementation/docs commit; records commit follows on the branch; no push).
**Evidence records:** `06-25-RED.log`, `06-25-SUMMARY.md`, captures `/tmp/r9-cls-a1` and `/tmp/r9-cls-a2`, host logs `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/v25-host/run{1,2}/`.

## What is ready for review

1. **Production certified migration path:** `migd --migrate --config` drives `migrate_ticketed` by default through `CertifiedAuthority` (authenticated domstate transaction client, Factotum source-proof minter, authoritative certified export, authenticated node/incarnation/config identity, fixed request IDs preserved across retries, expected node/incarnation ticket checks). The `--legacy` compatibility flag was removed on owner correction; `migd --migrate` exposes only the certified path. No environment/plain-9P identity fallback and no hardcoded policy/meter generation remains on the certified path.
2. **State and outcome hardening:** nonempty production stream/lease/quota/replay collection and authoritative binding; destination validation/activation via `RemoteTarget`/`MigFs`/`OsTarget`/`RemoteDestination`; authoritative adoption blob for FID modes/formats/offsets, stream cursor/credit, leases, quota, replay and VFS bytes; observable `AbortOutcome`; lost Prepare/Abort never thaw while indeterminate; lost Commit reconciles before action; post-Commit failures never roll back or thaw; `source_reaped=false` is never success.
3. **Live five-guest aarch64 HVF venue:** three durable-disk domstate replicas plus source/destination serving nodes over vde L2; fresh signed domstate fixture, canonical meshsetup protected profiles/publication, fresh private export seed; userland `migd --certified-export` holding real `ExportSession` state; production `migd --migrate`/`--serve --live --certified-config`; `migwork certified` workload/control modes. Passed twice with valid continuity markers (content/ro/write/stream/lease generation/quota/replay/used FID/session version 1→2/zero unrelated revokes/old-source refused), 13-case refusal preflight with zero effects, rollback-injected thaw, retry/abort-after-commit controls, domstate retry/leader/scope probes.
4. **Gate selftest and docs:** `mig_orchestrator.py --selftest-certified` passes with 10 named deliberate mutations; `docs/architecture/live-process-migration.md`, `docs/development/testing-and-ci.md`, `06-X64-KVM-HANDOFF.md`, `REQUIREMENTS.md`, `ROADMAP.md`, `STATE.md`, and `06-PLAN-INDEX.md` updated; `DIST-15`/`06-08`, integrated multinode driver, and Phase 6 left untouched/not closed.

## Verification evidence

- **RED:** `06-25-RED.log`.
- **Host/build/docs GREEN twice at `33a116326e19d9ca42eb32e7c0a91024ead256d3`:** every plan §6 command in both runs, `FAIL=0`; counts and log paths in `06-25-SUMMARY.md`. Includes `production_certified` 8 tests with lost Prepare/Commit/Abort reconciliation and post-Commit no-rollback; focused port suites; r9-domstate/domstate/migd/factotum/r9-9p; test-9p/test-user/test; check/clippy; both kernels and all four std programs; selftest/docs/syntax/diff checks.
- **Live aarch64 HVF PASS twice:** commands and captures:
  - `R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9-cls-a1 nix run .#boot-r9-certified-live-swap-a64`
  - `R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9-cls-a2 nix run .#boot-r9-certified-live-swap-a64`
  Both exited 0 with `certified-live-swap-a64 PASS (hvf)` and retained all five guest logs/transcripts; SHA-256 list in `06-25-SUMMARY.md`.
- **Required x86_64 KVM venue BLOCKED:** `R9_ACCEL=kvm R9_GATE_OUT=/tmp/r9-cls-x1 nix run .#boot-r9-certified-live-swap-x64` (and x2) could not run on this `aarch64-darwin` host because the flake provides the x64 app only on `x86_64-linux` and `/dev/kvm` is absent; both exited 1 with the missing `apps.aarch64-darwin.boot-r9-certified-live-swap-x64` attribute (full output in `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/v25-x64.txt`). No TCG/host/older substitution was made. `DIST-20` remains open and the x64 script is prepared for a native x86_64 Linux KVM host.

## Remaining limits recorded honestly

- The live fixture's serving-node export state is hosted by userland `migd --certified-export` around a real `ExportSession` (not kernel `#m` export serving); the migrated workload is a real kernel process moved through production `migd`.
- CRL/revoked identity abort, live lost-packet Prepare/Commit/Abort injection, live NoQuorum, and active/ambiguous refusal are covered by host/model tests/existing domstate gates rather than separately injected in the five-guest transcript. If owner requires these as additional live legs before closure, they remain follow-up additions alongside the x86_64 KVM venue.
- No physical/minimega/cross-node journal adoption claim; `DIST-15`/`06-08`, integrated multinode driver, and Phase 6 remain open.

## Decisions requested

1. Review and approve (or reject) the production certified `migd` authority/state/outcome implementation and the fresh aarch64 HVF live evidence; `DIST-20` stays open pending x64 KVM.
2. Schedule the required native x86_64 Linux `/dev/kvm` venue and run `boot-r9-certified-live-swap-x64` twice fresh (`/tmp/r9-cls-x1`, `/tmp/r9-cls-x2`) before ticking `DIST-20`.
3. Decide whether the named live-matrix limits above need extra live fixture controls before final closure.
4. **No AI/Claude attribution trailer was added.**
5. **Owner approval (2027-01-02):** owner approved Plan 06-25 and directed merging it to `main`; branch merged fast-forward and pushed to `origin/main` at code/evidence head `92d8b693`. A separate x86_64 KVM host-prep branch (`fix/06-25-x64-kvm`) carries the venue-run prep for the remaining open `DIST-20` x86_64 passes twice; `DIST-20` remains open.
