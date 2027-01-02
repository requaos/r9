# Phase 6 — Owner Stop 5 (final follow-up closure review)

**Date:** 2027-01-02. **Status: OWNER APPROVED 2027-01-02 — merged to `main` and pushed to `origin/main` at code/evidence head `aaccbd9f`; `DIST-20` remains open.**
**Scope:** Plan `06-24` closure of follow-up `DIST-17`..`DIST-21` (integrated multi-node gates, documentation sync, requirements/roadmap/state closure, cumulative `port/src` review).
**Branch:** `fix/06-24-closure` in `/Users/neilskinner/code/r9-06-24-closure`.
**Verified code head:** `30608310` (harness fix over `27b96b0a`; baseline `ea148c8a`).
**Evidence records:** `06-24-EVIDENCE.md`, `06-24-RED.log`, `06-24-SUMMARY.md`, `06-WAVE-5-11-PORT-DIFF.patch`.

## What is ready for review

1. **Integrated host/model scenarios:** `port/tests/domstate_integration.rs` (8 named scenarios) and `sys/src/libstd_r9/examples/domstate/tests/multinode.rs` (5 scenarios, including the three-replica/two-serving-node/one-client core topology with leader kill/partition, two-replica-loss refusal, serving-node isolation, stale-checkpoint liability, follower snapshot recovery, signed offline replacement, detached-session fencing and atomic used-FID accounting); registered in `xtask/src/test9p.rs` (45 legs / 90 specs).
2. **Integrated gate and selftests:** `gates/mesh/domstate-multinode.py` publishes `INTEGRATED_THREE_REPLICA_TWO_SERVER_CLIENT` and `REGRESSION_FULL_HOST_AND_BUILDS`, retains upstream row families, validates evidence ledgers, carries 10 deliberate-mutation selftests with named `MUTATION_*` failures, and docs assertions (`--check-docs`). `nix/gates/domstate-multinode-{a64,x64}.sh` are explicit venue entrypoints; because the integrated live driver is unavailable they return a visible `SKIPPED` exit 2, never a pass. Flake apps `boot-r9-domstate-multinode-{a64,x64}` added; `.github/workflows/gates.yml` adds only the deterministic host/model `host-domstate-integration` CI lane.
3. **Multipath harness repair:** `nix/gates/mesh-multipath-a64.sh`, `gates/mesh/two-vm-multipath.expect`, `gates/mesh/two-vm-l2-common.tcl` now stage the loopback domstate/quota fixture/disks, warm the serving-node allowance over a clean single-path TCP mount, pass `quota=/mesh/quota-a.cfg`, and reset the marker read offset. This fixes 06-20/06-21 harness drift without weakening any production assertion.
4. **Documentation and canonical contracts synchronized:** `docs/protocols/9p2000-aead.md` (EXT_MIGRATION_TICKET bit 15/385-byte ticket, operation-ID/classification/replay/reconciliation, COMPOUND_EQUOTA 122, durability barriers, ticketed certified LIVE_SWAP, full 0x27 multipath offer and explicit datagram requirement, Metadata/Control single-path, evidence matrix), `docs/mesh/domstate.md`, `docs/mesh/rbac-and-quotas.md`, `docs/architecture/storage-durability.md`, `docs/mesh/cpu-service.md`, `docs/architecture/security.md`, `docs/architecture/live-process-migration.md`, `docs/reference/{decisions,glossary}.md`, `docs/development/testing-and-ci.md`, `HowItWorks.md`, `UNSAFE-AUDIT.md`; dated superseding notes added to `.planning/CANONICAL-*` preserving historical records.
5. **Planning/requirements records:** `REQUIREMENTS.md` proposes closing `DIST-17`, `DIST-18`, `DIST-19`, `DIST-21` with evidence links and explicit limits, leaves `DIST-20` open with the named blocker and leaves `DIST-15` untouched; `ROADMAP.md` checks `06-16`..`06-23`, leaves `06-24` unchecked for owner review, leaves `06-08`/Phase 6 open (`06-15` already complete on x86_64 KVM and landed 2026-12-31); `STATE.md` and `06-PLAN-INDEX.md` point at this stop and the actual evidence head/skips.

## Verification evidence

- **RED:** `06-24-RED.log` captures pre-update doc-assertion failures (`STALE_UNCONDITIONAL_CERTIFIED_LIVE_SWAP_REJECTION`, `MISSING_EXT_MIGRATION_TICKET_DOC`) and all 10 named harness mutation failures; integrated targets passed on the inherited 06-17..06-23 implementation without weakening production assertions.
- **Host/build/docs GREEN twice at `30608310`:** logs `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/v24-host/run{1,2}/`, `FAIL=0` both runs. Focused port 76 (domstate_integration 8, certified_live_swap 3, certified_multipath 8, exportfs_multi_client 29, exportfs_rbac_reclaim 28); durability_barrier 8; r9-domstate 4; domstate 45; migd 35; r9-9p 110; factotum 99/1 ignored; test-9p 1,062/90 blocks; test-user 1,375/2 ignored/59 blocks; test 6,318/11 ignored/316 blocks; check/clippy; x86-64 q35cpu + aarch64 virtshell builds; std domstate/migd/factotum both architectures; threat_model 10; d17 contract clean; docs links/terminology/mermaid; canonical loopback ALL STAGES PASS; shell/py syntax; selftest/check-docs; `git diff --check`.
- **Live aarch64 HVF PASS twice (logs `.../v24-live/`, captures `.../v24-live/captures/`):** durability powerfail (16-row matrix sha `aeab36deb6e2dff00ca3263669a448ab5a70d193dcbf8d165f77c4ef1c510fd7`, forced QEMU kills only — not physical media), four-guest domstate (`domstate-live: PASS`), six-guest two-serving-node quota (`quota-witness: PASS` with aggregate/FID/outage/expiry/renewal/anonymous/congestion/stale-liability markers), single-path stream regression, and (at `30608310`) certified multipath (offer 0x27 routes=2, round-robin, affinity, failover inner=identical, metadata-control primary, STREAM-DONE/BYTES-OK/MP-OK).
- **Failed / skipped venues (explicit, never PASS):** `gates/mig/mig-two-vm-a64.sh` FAILED twice in pre-check (`r9-cc never answered`/`cc port read timed out`/`devvirtioport: host is not connected`), no migration scenario completed; `nix/gates/domstate-multinode-{a64,x64}.sh` SKIPPED exit 2 (integrated live driver unavailable); all x86_64 live commands SKIPPED on this `aarch64-darwin` host (no x86_64-linux KVM venue; historical KVM runs in `06-X64-KVM-HANDOFF.md` are dated history, not fresh 06-24 captures); physical NVMe/SD power-cut, minimega, physical network, cross-node journal adoption/uncertified restart replay, and live certified `LIVE_SWAP` are unclaimed.

## Requirement disposition

- **`DIST-17` proposed closed** (replicated aggregate durable quota, FID headroom/open count, crash liability, detached sessions; host/model + recorded QEMU a64 HVF/x64 historical gates; limits: integrated live driver skipped, serving guests use `quotanode` shared port runtime, kernel `#I` listener host/build-tested, no physical/minimega claim).
- **`DIST-18` proposed closed** (operation-ID classification/wire/journal/reconciliation, compound status 122 zero effects, burst/forward; host/userland green twice; live kernel same-ID assertions remain host/userland-only).
- **`DIST-19` proposed closed** (four QoS classes, elastic borrow, congestion defer/refuse, control exemption; host/model + recorded six-guest quota witness; no live kernel listener/physical claim).
- **`DIST-20` remains OPEN:** host/model ticketed `LIVE_SWAP` transaction/ticket/old-source fence/no-unrelated-revokes/atomic used-FID/rollback/retry evidence is green, but the live certified migration venue was not achieved (a64 harness failed twice pre-check; x64 KVM unavailable) and production `migd --migrate` remains the classic transport path without three-replica certified-export assertions. Blocker is named in `REQUIREMENTS.md` and `06-24-EVIDENCE.md` §4.6/§4.8.
- **`DIST-15`/`06-08` open, Phase 6 not marked complete**; `06-15` is complete on the x86_64 KVM venue and landed on `main` 2026-12-31 (`06-15-SUMMARY.md`, `d9db2a35`), not an open item. Unrelated requirements/phases untouched.

## Cumulative `port/src` diff and decisions requested

Cumulative follow-up diff from `ea148c8a` to `30608310` is in `06-WAVE-5-11-PORT-DIFF.patch` (38 files, +12,633 / −718; `git diff --check` clean); it includes the 06-17..06-23 production changes already landed on main through the follow-up; 06-24 adds tests/gates/docs/planning only and no `port/src` production edit. It is presented for owner review rather than re-litigating component designs.

1. **Review and approve or reject Plan 06-24** and the proposed `DIST-17`/`18`/`19`/`21` closure ticks with their recorded limits.
2. **Decide `DIST-20`:** wire production `migd` and a three-replica domstate + certified-export live fixture, run it twice on an available venue, and record fresh captures before ticking; keep open meanwhile.
3. **Decide whether the integrated three-replica/two-serving-node live driver** must be built before final closure or whether the explicit `SKIPPED` host/model complement is accepted for this follow-up.
4. **No AI/Claude attribution trailers were added.**
5. **Owner approval (2027-01-02):** owner approved Plan 06-24 and the proposed `DIST-17`/`18`/`19`/`21` closure ticks; branch merged fast-forward to `main` and pushed to `origin/main`. `DIST-20` and the integrated live driver follow-up remain open directions recorded below.

---

# Historical record (preserved verbatim) — earlier Owner Stop 5 (Wave 6 review, 2026-12-31)

# Phase 6 — Owner Stop 5 (Wave 6 review)

**Date:** 2026-12-31. **Status: AWAITING OWNER REVIEW — not self-approved; no push.**
**Scope:** Wave 6 plans `06-17` (durability barriers, `DIST-17`/`DIST-18`) and `06-23` (certified BulkPage multipath, `DIST-21`).
**Branch:** `planning/phase-6-decisions-d17-d27`, rebased onto `origin/main` `9d477937`, verified code head `a0babd26` (ahead of origin; not pushed).
**Baseline:** `58289e55` (06-16 contract freeze approved); rebased work also includes `origin/main` CI/gate fixes through `9d477937` (`fix(mesh)` accepted-refusal logging, `fix(aeadloop)` fixed-user loopback attach).

## What is ready for review

1. **06-17 durability implementation** — fd 52 `SYNC` ABI + std `fsync`/`datasync`; `DEV_MNT`/`DEV_SD` routing; `SdDurability` capability matrix with real virtio FLUSH/write-through and explicit unsupported backends; `venti::blockdev::{DurabilityCapability, DurableBlockDevice, require_durable}`; Fossil/Venti `FileBlockDev` + `fossilsrv::Handler::sync`; local-extended `devmnt` fenced sync with lease-revoke callback servicing/pumping; opt-in `fstest --durability-probe/--durability-verify`; forced power-cut gate harness and `docs/architecture/storage-durability.md`.
2. **06-17 live evidence** — `nix run .#boot-r9-durability-powerfail-a64` passed twice consecutively at `a0babd26` over all 16 cases (writeback/FLUSH + write-through × 8 cut points), identical matrix SHA-256 `aeab36deb6e2dff00ca3263669a448ab5a70d193dcbf8d165f77c4ef1c510fd7`; logs `.../opencode/durability-a64-rebased-final-{1,2}.log`, matrix TSVs `.../opencode/durability-a64-rebased-matrix-{1,2}.tsv`, captures under `target/gates/durability-powerfail-a64/`.
3. **06-23 multipath implementation + live wiring** — certified `0x27` server offer and policy, explicit datagram transport validation, required-multipath fail-closed route installation on `Mnt`/`ExportSession`, certified rebind checks, reuse of `mesh_route`, production headers-mode UDP carrier, `#m/ctl mount` comma-separated endpoint list, factotum `localnode` RPC identity, authenticated endpoint admission, route-aware reply/markers, ARP neighbor restoration across address removal, and 8 new host pins (`certified_multipath.rs`) preserving all existing multipath/transport/export pins.
4. **06-23 live evidence** — `nix run .#boot-r9-mesh-multipath-a64` passed twice consecutively at `a0babd26`: two authenticated L2 endpoints, all five required marker lines (including `mesh: multipath failover route=1->0 inner=identical` after dropping the secondary endpoint), background `/mnt/arm64/bin/cp` transfer completed (`STREAM-DONE`), `hcmp` confirmed `BYTES-OK`, hello-after and `MP-OK` passed. Logs `.../opencode/mesh-multipath-a64-rebased-final-{1,2}.log`; captures `.../mesh-multipath-a64-rebased-final-{1,2}-node-{a,b}.log`.
5. **Evidence records** — `06-17-SUMMARY.md`, `06-23-SUMMARY.md`, `06-17-RED.log`, `06-23-RED.log`, `docs/architecture/storage-durability.md`.

## Verified host/build evidence (twice consecutively at `a0babd26`)

All 17 plan commands exited 0 in both runs with identical results: focused durability suites (`durability_barrier` 8, `devsd_tests` 28, `virtio_blk_tests` 21, `nvme_tests` 21, `venti blockdev` 5, fossilsrv 15, ventisrv 21), focused certified/transport suites (66 passed: 8/12/9/29/8), `cargo xtask test-9p` 976 passed / 78 result blocks, `cargo xtask test-user` 1320 passed / 2 ignored (50 blocks), `cargo xtask test` 6112 passed / 0 failed / 11 ignored (288 blocks), `check`/`clippy`, and all four x86-64/aarch64 builds. Logs: `.../opencode/wave6-verify-{1,2}.log`.

## Live gates and explicit skips

- **a64 durability power-cut:** **PASSED twice** at `a0babd26` (`durability-a64-rebased-final-{1,2}.log`; matrix TSVs `durability-a64-rebased-matrix-{1,2}.tsv`, 17 rows / 16 data rows, identical SHA-256 `aeab36de…0fd7`). QEMU forced kills only; no physical-hardware claim.
- **x64 durability power-cut:** **SKIPPED** — `nix run .#boot-r9-durability-powerfail-x64` requires x86_64-linux; this host is aarch64-darwin. Must run twice on x86_64-linux/KVM before closure.
- **a64 existing stream regression:** **PASSED twice** at `a0babd26` (`mesh-stream-a64-rebased-final-{1,2}.log`) — single-path certified mount/exec only, **not** multipath evidence.
- **a64 multipath live gate:** **PASSED twice consecutively** at `a0babd26` (`mesh-multipath-a64-rebased-final-{1,2}.log`) — production two-endpoint authenticated UDP carrier, round-robin/affinity, first failover `1->0` on secondary drop with identical inner packets, Metadata/Control primary, mid-transfer background stream completed, byte comparison passed, hello-after and `MP-OK` passed. QEMU/HVF L2 venue only; no physical-network claim.
- **x64 multipath live gate:** **SKIPPED** — `boot-r9-mesh-multipath-x64` is x86_64-linux-only; unavailable on this aarch64-darwin host. Must run twice on x86_64-linux/KVM before closure.
- **x64 stream regression:** **SKIPPED** — x86_64-linux-only flake app.

## Open items / decisions requested

1. **Review and approve Wave 6** (or reject with required revisions), including the `origin/main` rebase through `9d477937` and restored merge-resolved branch content at `a0babd26`.
2. **Decide how to handle the remaining live-evidence gaps before Wave 7:** (a) `06-23` x64 multipath gate needs an x86_64-linux host, and (b) `06-17` x64 QEMU power-cut gate needs an x86_64-linux host. `DIST-17`, `DIST-18`, and `DIST-21` are intentionally unticked; `06-24` owns final closure, and `06-18` (Wave 7 consensus core) has not been started.
3. **No push has been performed.** Awaiting owner direction; no AI/Claude attribution trailers were added.
