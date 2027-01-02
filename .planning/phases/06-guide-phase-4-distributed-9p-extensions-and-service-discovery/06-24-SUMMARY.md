# Plan 06-24 — Integrated Multi-Node Gates, Documentation and Follow-Up Closure (`DIST-17`..`DIST-21`)

**Status (2027-01-02): OWNER APPROVED; landed on `main` and pushed to `origin/main` at code/evidence head `aaccbd9f` (landing record follows); `DIST-20` remains open.**
**Branch/worktree:** `fix/06-24-closure` in `/Users/neilskinner/code/r9-06-24-closure`.
**Verified code head:** `30608310` (harness fix over `27b96b0a` integrated gate/docs sync; baseline `ea148c8a`).
**Evidence:** `06-24-EVIDENCE.md`, `06-24-RED.log`, `06-OWNER-STOP-5.md`, `06-WAVE-5-11-PORT-DIFF.patch`.

## Delivered artifacts

- **Integrated host/model targets:** `port/tests/domstate_integration.rs` (8 named scenarios: durability torn/unsupported refusal, OPID mutation/recovery, compound/burst/forward, certified ticketed LIVE_SWAP policy, detached-session registry fencing, multipath offer/explicit datagram/single-path Metadata/Control, allowance/quota reasons/control exemption, anonymous children/congestion) and `sys/src/libstd_r9/examples/domstate/tests/multinode.rs` (5 scenarios: three-replica/two-serving-node/one-client integrated topology, stale checkpoint liability, follower snapshot/serving-node isolation, signed offline replacement, atomic used-FID accounting move). Registered `domstate_integration` in `xtask/src/test9p.rs` (45 legs / 90 specs).
- **Integrated gate driver/selftests:** `gates/mesh/domstate-multinode.py` publishes frozen top-level names `INTEGRATED_THREE_REPLICA_TWO_SERVER_CLIENT` and `REGRESSION_FULL_HOST_AND_BUILDS`, retains upstream row families, validates ledgers, carries 10 deliberate mutation selftests (`MUTATION_*` named failures) and documentation assertions (`--check-docs`); `nix/gates/domstate-multinode-{a64,x64}.sh` are explicit venue entrypoints returning visible `SKIPPED` (exit 2) because the integrated live driver is not available; flake apps `boot-r9-domstate-multinode-{a64,x64}` added; `.github/workflows/gates.yml` adds deterministic `host-domstate-integration` host/model CI leg only (no unexecuted live lane reported as pass).
- **Harness repair:** `nix/gates/mesh-multipath-a64.sh`, `gates/mesh/two-vm-multipath.expect`, `gates/mesh/two-vm-l2-common.tcl` now stage the loopback three-replica domstate/quota fixture/disks, warm the serving-node allowance via a clean single-path TCP mount, pass `quota=/mesh/quota-a.cfg` to `export`, and reset the marker read offset for the client wait. This fixed pre-existing 06-20/06-21 harness drift without weakening production assertions.
- **Documentation sync:** `docs/protocols/9p2000-aead.md` (EXT_MIGRATION_TICKET, operation-ID/compound/quota, durable barriers, ticketed LIVE_SWAP, multipath offer/evidence matrix), `docs/mesh/domstate.md` (implementation/evidence/venues), `docs/mesh/rbac-and-quotas.md`, `docs/architecture/storage-durability.md`, `docs/mesh/cpu-service.md`, `docs/architecture/security.md`, `docs/architecture/live-process-migration.md`, `docs/reference/{decisions,glossary}.md`, `docs/development/testing-and-ci.md`, `HowItWorks.md`, `UNSAFE-AUDIT.md`; dated superseding notes added to `.planning/CANONICAL-*` with historical records preserved.

## RED evidence

`06-24-RED.log` records the new targets, 10 named mutation failures, and pre-update documentation failures (`STALE_UNCONDITIONAL_CERTIFIED_LIVE_SWAP_REJECTION`, `MISSING_EXT_MIGRATION_TICKET_DOC`). The integrated targets execute green on the inherited 06-17..06-23 implementation; no production assertion was weakened.

## GREEN — host/build/docs twice at `30608310`

Exact matrix in `06-24-EVIDENCE.md` §3; raw logs `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/v24-host/run{1,2}/` (`FAIL=0` both runs, identical counts):
- focused port 76 (domstate_integration 8, certified_live_swap 3, certified_multipath 8, exportfs_multi_client 29, exportfs_rbac_reclaim 28), durability_barrier 8; r9-domstate 4; domstate 45; migd 35; r9-9p 110; factotum 99/1 ignored; `test-9p` 1,062/90 blocks; `test-user` 1,375/2 ignored/59 blocks; `test` 6,318/11 ignored/316 blocks; check/clippy; x86-64 q35cpu and aarch64 virtshell builds; std domstate/migd/factotum both architectures; threat_model 10; d17 contract clean; docs links/terminology/mermaid; canonical loopback `ALL STAGES PASS`; shell/py syntax; selftest/check-docs; `git diff --check`.

## GREEN / FAILED / SKIPPED — live venues

Details/captures in `06-24-EVIDENCE.md` §4; stdout logs under `.../v24-live/`, captures under `.../v24-live/captures/`:
- **PASSED twice aarch64 HVF at `27b96b0a`:** `boot-r9-durability-powerfail-a64` (16-row matrix sha `aeab36de…0fd7`), `boot-r9-domstate-a64` (`domstate-live: PASS`), `boot-r9-domstate-quota-a64` (`quota-witness: PASS` with aggregate/FID/outage/expiry/renewal/anonymous/congestion/stale-liability markers), `boot-r9-mesh-two-vm-stream-a64` (single-path stream regression).
- **PASSED twice aarch64 HVF at `30608310`:** `boot-r9-mesh-multipath-a64` (offer=0x27 routes=2, round-robin, affinity, failover inner=identical, metadata-control primary, STREAM-DONE, BYTES-OK, MP-OK). Initial runs at `27b96b0a` exposed the harness drift fixed in `30608310`.
- **FAILED twice pre-check / NOT CLAIMED:** `gates/mig/mig-two-vm-a64.sh` (`r9-cc never answered`/`cc port read timed out`/`devvirtioport: host is not connected`; no migration scenario completed).
- **SKIPPED twice (exit 2):** `nix/gates/domstate-multinode-{a64,x64}.sh` — integrated live driver unavailable; host/model rows validated separately.
- **SKIPPED (host mismatch):** all x86_64 live commands (no `x86_64-linux` KVM venue on `aarch64-darwin`); historical x64 KVM runs in `06-X64-KVM-HANDOFF.md` remain dated history, not fresh 06-24 runs.
- **SKIPPED / unclaimed:** physical NVMe/SD power-cut, minimega, physical network, cross-node journal adoption/uncertified restart replay, live certified `LIVE_SWAP`.

## Requirements / planning disposition

- **DIST-17, DIST-18, DIST-19, DIST-21:** proposed ticked in REQUIREMENTS.md with evidence links and actual limits (host/model + recorded a64/x86_64 QEMU where applicable; integrated live driver skipped; no physical/minimega/TCP-multipath claim; live kernel op-ID assertions host-only; live serving-node quota guests use native `quotanode` over shared `port`, kernel `#I` listener host/build-tested).
- **DIST-20 (certified LIVE_SWAP through domstate):** **left OPEN.** Host/model ticket/transaction/fencing/accounting/rollback evidence is green, but the live certified migration venue is failed pre-check/not claimed and production `migd --migrate` remains the classic transport path; blocker named at owner stop.
- **DIST-15**, `06-08`, and unrelated open items unchanged; `06-15` was already completed on the x86_64 KVM venue and landed on `main` 2026-12-31 (`06-15-SUMMARY.md`, `d9db2a35`) and is not an open item (the 06-24 plan's set-aside note was stale); Phase 6 is **not** marked complete. Owner Stop 5 written at `06-OWNER-STOP-5.md`; no push.

## Cumulative `port/src` diff

`git diff ea148c8a..HEAD -- port/src > .planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-WAVE-5-11-PORT-DIFF.patch` (38 files, +12,633 / −718; full diff in the patch file; reviewed at owner stop). `git diff --check` clean.

## Remaining work / owner decisions

1. Review and approve/reject 06-24 closure; approve or reject proposed `DIST-17`/`18`/`19`/`21` ticks and the open `DIST-20` disposition.
2. To close `DIST-20`: wire production `migd` and a three-replica domstate/certified-export live fixture, run it twice on available venues, and record fresh captures (x86_64 KVM venue or successor).
3. Decide whether integrated live driver work (three replicas + two serving nodes + one client in one live scenario) is required before closure or accepted as explicit skipped host/model complement.
4. No push has been performed; branch awaits owner review.
