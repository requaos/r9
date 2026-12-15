---
schema_version: 1
open_count: 3
waived_count: 3
fixed_count: 23
total_count: 29
last_updated: 2026-12-15T13:50:00.000Z
---

# Broken Windows Ledger

> Cross-phase defect register. With `workflow.windows_enforce` enabled, `/gsd-ship` blocks while `open_count > 0`.
> Waive with `gsd-tools windows waive <id> "<reason>"` (reason required).
> Mark fixed with `gsd-tools windows fixed <id>`.

## Phase 18 review — 2026-12-15

Three historical items remain open. All three Wave 4 findings are now fixed: **#27** (x86_64 kstack alignment — fixed in `a0082d1d`), **#28** (IMAP UID filtering — fixed in `8c748a77`) and **#29** (CRL test wording — fixed in `38c8720b`). Earlier plan deviations are **#2** ([test commit order](milestones/v3.0-phases/01-stage-p0-cross-build-harness/01-18-SUMMARY.md)), **#4** ([driver edits](milestones/v3.0-phases/01-stage-p0-cross-build-harness/01-21-SUMMARY.md)) and **#10** ([Miri on `PATH`](milestones/v3.0-phases/03-guide-phase-1-crypto-and-ds-foundations/03-02-SUMMARY.md)).

The closures below use the original runs and fixes. `resolved_at` records when the ledger was reconciled. Phase 18 Wave 4 ran on Darwin arm64: `check`, `clippy`, `test` (3,187 passes across runs, 6 ignored) and the ARM64 QEMU smoke passed at `34ec05da`. It did not run the x86_64 host tests.

- **#3, #5, #6:** [Stop B3](milestones/v3.0-phases/01-stage-p0-cross-build-harness/01-33-SUMMARY.md), [x86_64 rfork results](milestones/v3.0-phases/02-guide-phase-0-design-lock-and-rfork-flag-reservation/evidence/owner-stop/RESULTS.md) and [TPHT implementation](milestones/v3.0-phases/03-guide-phase-1-crypto-and-ds-foundations/03-06-SUMMARY.md).
- **#13–16, #18–19, #21:** [Phase 5 Stop 4](phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-OWNER-STOP-4.md) records the x86_64 host suite and individual KVM gates. See also the [cache ownership tests](../port/src/pagecache.rs) and [ARM64 pressure results](phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-21-SUMMARY.md).
- **Waivers:** The owner accepted #11's [64-seed Miri runtime](milestones/v3.0-phases/03-guide-phase-1-crypto-and-ds-foundations/evidence/closing-suite.md) in [Phase 3 UAT item 3](milestones/v3.0-phases/03-guide-phase-1-crypto-and-ds-foundations/03-UAT.md). #23 remains manual-only. The [Phase 8 x86_64 review](phases/08-smp-scale-out-and-deferred-verification/08-X8664-REVIEW.md) distinguishes #25's original reset from an eight-CPU serial-output stall. The latter led to a print cap, not a clean post-fix series.

## Register

| id | phase | kind | file | line | description | status | reason | recorded_at | resolved_at |
|----|-------|------|------|------|-------------|--------|--------|-------------|-------------|
| 1 | 01 | deviation | .planning/phases/01-stage-p0-cross-build-harness/witness/evidence/stop-a/mac-builder-probe.txt |  | Plan 01-12 added a sixth evidence file beyond files_modified so the mac-builder VERDICT has a real EVIDENCE path | fixed |  | 2026-11-23T05:41:27.470Z | 2026-11-23T05:41:31.253Z |
| 2 | 01 | deviation | xtask/src/gate.rs |  | Task 2 (tdd=true) landed its behaviour tests with the implementation in one feat commit; no separate RED commit exists (recorded in 01-18-SUMMARY) | open |  | 2026-11-23T11:15:31.637Z |  |
| 3 | 01 | unrun-verify | xtask/src/gate.rs |  | The quick gate's KVM witness runs (green twice, force-no-rio non-zero) are queued for stop B (plan 01-22) | fixed | 01-33 Stop B3 (b8575463): both KVM runs passed and the forced no-rio control failed as expected. | 2026-11-23T11:15:32.026Z | 2026-12-15T13:13:00.000Z |
| 4 | 01 | deviation | gates/aarch64/drive-r9.expect |  | Plan 01-21's unreferenced drive-r9 rewire needed two support lines beyond path/env tokens (the R9_GATE_OUT capture expression and its mkdir) because the Harvey launcher run-r9.sh was not moved; every assertion, marker, stage and timeout is unchanged (recorded in 01-21-SUMMARY) | open |  | 2026-11-23T12:03:50.195Z |  |
| 5 | 02 | unrun-verify | x86_64/src/syscall.rs |  | The x86_64 rfork_reserved_bits_are_unsupported mask test and the RFPROC import in x86_64/src/proc.rs mod tests were not compiled or run on the Mac; first witness is the owner's x86_64 Linux host at the end-of-phase stop (D-24, plan 02-06) | fixed | 02-06 round 2: x86_64 Linux host-tests.log records rfork_reserved_bits_are_unsupported ok at 4624ea2. | 2026-11-24T02:35:39.402Z | 2026-12-15T13:13:00.000Z |
| 6 | 03 | stub | ds/src/tpht/mod.rs | 1 | tpht module is a doc-only skeleton; implementation lands in plan 03-06 (DS-01..DS-05) | fixed | 03-06 implemented Feistel quotienting and FlattenedTphtShard (ca2ae40c, b05fea6f); shard tests passed at 8143473a. | 2026-11-24T14:27:39.839Z | 2026-12-15T13:13:00.000Z |
| 7 | 03 | stub | ds/src/roaring.rs | 1 | roaring module is a doc-only skeleton; implementation lands in plan 03-05 (DS-06) | fixed |  | 2026-11-24T14:27:40.129Z | 2026-11-24T14:45:24.496Z |
| 8 | 03 | stub | ds/src/setops.rs | 1 | setops seam is a doc-only skeleton; the four hot loops land in plan 03-05 (D-20) | fixed |  | 2026-11-24T14:27:40.406Z | 2026-11-24T14:45:24.771Z |
| 9 | 03 | stub | ds/src/clientset.rs | 1 | clientset module is a doc-only skeleton; implementation lands in plan 03-05 (DS-06) | fixed |  | 2026-11-24T14:27:40.689Z | 2026-11-24T14:45:25.044Z |
| 10 | 03 | deviation | flake.nix |  | Plan 03-02 Task 2 appends $R9_MIRI_TOOLCHAIN/bin to PATH in the devshell shellHook (never prepends, so the pinned cargo/rustc are not shadowed) so the plan's literal MIRI-VERSION verify finds cargo-miri; recorded in 03-02-SUMMARY deviations | open |  | 2026-11-24T14:32:01.421Z |  |
| 11 | 3 | deviation | .planning/phases/03-guide-phase-1-crypto-and-ds-foundations/evidence/closing-suite.md | 112 | Miri over the 120-second budget at phase end: MIRI-TIME closing-run-1 350 and closing-run-2 389 for 64 seeds over 29 tpht tests; no fix permitted in plan 03-10 (no source edits), reported for phase-end review | waived | Owner accepted the latency deviation with coverage intact on 2026-11-24 (03-UAT item 3, v3.0-MILESTONE-AUDIT.md). | 2026-11-24T17:11:56.508Z | 2026-12-15T13:13:00.000Z |
| 12 | 05 | unmet-truth | aarch64/src/proc.rs |  | 05-22: aarch64 -smp 2 smoke under HVF (gicv3) passes only ~50% — fork/exec-sweep corruption (wire garbage / mid-sweep stall); TCG gicv2 -smp 2 twice-consecutive green, R9_SMP=1 solid. FIXED by 339036f (the HVF kstack-handoff debug session): reschedule published a preempted proc Ready+enqueued while the CPU still ran on its kernel stack (a sibling could take traps on the same stack), and the secondary's sched loop ran IRQ-unmasked so an IRQ in the pick_next→trap_return handoff restored a scheduler-stack EL1h frame. Proc::on_cpu + the sched-loop release handoff close both; HVF -smp 2 smoke 8/8 consecutive after the fix (was 6/13), tripwire in pick_next guards the invariant | fixed |  | 2026-11-26T14:44:09.375Z | 2026-11-26T16:05:00.000Z |
| 13 | 05 | unrun-verify | x86_64/src/platform/q35/acpi.rs |  | 05-11: MADT/lapic host pins compile-proven by error-diff on aarch64 dev host (x86_64 crate test harness is x86_64-host-only); assertion-level run lands on CI x86_64 runners | fixed | Phase 5 Stop 4: the x86_64 host suite included the q35 MADT and LAPIC tests; xtask CI passed 10/10 at 307f63e. | 2026-11-26T16:57:27.518Z | 2026-12-15T13:13:00.000Z |
| 14 | 05 | unrun-verify | x86_64/src/platform/q35/timer.rs |  | 05-12: tick_plan/tick_rearm host pin unchanged in behavior but the x86_64 crate test harness is x86_64-host-only (aarch64 dev host cannot compile it — 05-11's recorded constraint); assertion-level run lands on CI x86_64 runners | fixed | Phase 5 Stop 4: the x86_64 host suite included tick_accounts_once_and_rearms; xtask CI passed 10/10 at 307f63e. | 2026-11-26T17:59:03.744Z | 2026-12-15T13:13:00.000Z |
| 15 | 05 | unrun-verify | x86_64/src/proc.rs |  | 05-24 follow-up (c9d43c8): the on_cpu owner-scoped release + owned_pick_give_up cycle-guard host pins are compile-pinned on the aarch64 dev host and their logic passed a standalone extraction run, but the x86_64 crate test harness is x86_64-host-only (05-11's recorded constraint); assertion-level run lands on CI x86_64 runners | fixed | Phase 5 Stop 4: the x86_64 host suite included both ownership and cycle-guard tests; xtask CI passed 10/10 at 307f63e. | 2026-11-26T18:30:37.477Z | 2026-12-15T13:13:00.000Z |
| 16 | 5 | deviation | aarch64/src/proc.rs |  | 05-18 known limiter: written initialised-data pages stay in palloc.hash and are not freed at exec/exit (no cache-removal API); frames reclaimed only by a future explicit drop path. Keys salted per pid+exec gen so entries are unreachable; 05-21 pressure workload to decide. | fixed | 9b44557e: mark_data_dirty removes the written page from the cache so exec/exit can release it. Regression: mark_data_dirty_removes_the_page_permanently. | 2026-11-27T00:04:51.163Z | 2026-12-15T13:13:00.000Z |
| 17 | 05 | deviation | gates/aarch64/smp-stress.expect | 189 | smp-stress kernel halts deterministically under 2-CPU #M readers + exec churn (InstructionAbortSameEl pc=far=0x9b7728f0); gate RED | fixed |  | 2026-11-27T01:42:43.603Z | 2026-11-27T04:54:13.913Z |
| 18 | 05 | deviation | gates/aarch64/mem-pressure.expect |  | mem-pressure passes boot/pin/re-fault but reports dropped_text=0 dropped_data=0 pinned_skipped=0 at the 8 MiB cap; cap 512 hits DataAbortSameEl far=0x20118 | fixed | 667170b9, 299153e1: bounded pressure reclaimed 48 frames with zero free failures on three HVF runs and one TCG run. Pin skipping is tested on the host. | 2026-11-27T01:42:45.572Z | 2026-12-15T13:13:00.000Z |
| 19 | 05 | deviation | gates/x86_64/mem-pressure.expect |  | x86_64 mem-pressure pinned reader uses 'sleep', which the minimal chain image does not stage (needs an hsleep/manifest fix) | fixed | 12d6a97f added the mempressure image; 0d3aaac9 replaced the sleep workload with a bounded hseq/hsort burst. KVM passed at 5246d5a. | 2026-11-27T01:42:45.875Z | 2026-12-15T13:13:00.000Z |
| 20 | 05 | unrun-verify | .planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-21-PLAN.md |  | 05-21 clippy legs + Miri not run and x86_64 stress/pressure gates deferred to CI TCG/owner KVM (aarch64 macOS host cannot run x86_64 grub-mkrescue/authdomain venue) | fixed |  | 2026-11-27T01:42:46.198Z | 2026-11-27T04:54:17.218Z |
| 21 | 05 | unrun-verify | .github/workflows/gates.yml |  | 05-21: the x86_64 live stress/pressure legs (boot-r9-smp-stress-x64, boot-r9-mem-pressure-x64) are wired into CI TCG and the full xtask tier but cannot run on this aarch64 macOS host (Linux-only grub-mkrescue/authdomain venue); first live run lands on CI and the owner's 2-core KVM host at Owner Stop 4 (D-33) | fixed | Phase 5 Stop 4 sections 3–4: both gates passed on x86_64 KVM at 5246d5a; gates CI passed 19/19 at 307f63e. | 2026-11-27T04:54:17.547Z | 2026-12-15T13:13:00.000Z |
| 22 | 13 | deviation | xtask/manifests/amd64/chain.toml |  | ventitest chain staging withheld: the image engine rejects the owner's single-file source="tree" licence entry; the owner chooses the staging mechanism | fixed |  | 2026-12-12T02:52:31.974Z | 2026-12-12T02:59:38.243Z |
| 23 | 13 | unrun-verify | nix/gates/venti-scale-x64.sh |  | boot-r9-venti-scale-x64 live leg not run: this host is aarch64-darwin and the app is x86_64-linux (GATE-VENUE not-linux); the tick waits for CI or an x86_64-linux venue | waived | Owner D-35 (2026-12-12): no hardware backs a 300 TiB image, and CI must stay fast and cheap — the 300 TiB/1 TiB gate is manual-only, its CI job is removed, and STOR-09/11/12 stay unticked until a capable venue runs it. | 2026-12-12T03:11:44.325Z | 2026-12-12T03:26:04.310Z |
| 24 | 08 | deviation | sys/src/cmd/rc/exec.c |  | [re-homed legacy WINDOWS #49] 08-09: rc's argv-stack-underflow flake residual — 'pushword but no argv!' + abort fired inside baked fixtures (netip-loopback.rc's udp spin; netip-static.rc's captures) AND in the plain 05-12 smoke's typed echo stage, on gicv3+hvf only (2/~6 HVF runs today; 0 TCG runs across the phase's whole gate history; the 06-07 Xbackq fix covered the top-level case — the residual fires in other op sequences; the aborted child's exit status prints <bad utf8>). Pre-existing class, HVF-timing-exposed; the CI/truth venue is TCG. Recorded in the phase's deferred-items.md | fixed | Re-homed from frozen .planning/legacy/WINDOWS.md #49 and CLOSED 2026-12-12 (Phase 8 SMP-06 hygiene): root-caused and fixed across TTBR0/TTBR1 isb (cb9cde3), dsb ishst + TLBI (57e2952), rfork_copy D-cache clean + I-cache invalidation (79c55b1), deterministic boot-time 64/64 TextCopy I-cache selftest (46a5c87), and SMP-2 kstack ownership (339036f); zero fork-child stale-instruction fires across Phase 9 HVF std/suite gates (29/29) and Phase 6 HVF multi-VM mesh gates. Reopener: any fork-child stale-instruction or rc argv fault in the Phase 8 SMP-05 full HVF series (see .planning/phases/08-smp-scale-out-and-deferred-verification/08-WINDOWS-TRIAGE.md). | 2026-11-06T06:30:00.000Z | 2026-12-12T04:00:00.000Z |
| 25 | 08 | deviation | nix/gates/stress-r9-net-x64.sh |  | [re-homed legacy WINDOWS #66] x86_64 silent triple fault under 8-way concurrent bulk transfer (~8%/run at r9 8f3ff11, 2026-11-13; instrument: boot-r9-stress-x64); owner ruled 2026-11-22 to fix on an x86_64 KVM host venue (Phase 8 SMP-06). | waived | Neil Skinner ratified the waiver on 2026-11-13. 08-X8664-REVIEW.md: KVM passed 25/25, 50/50 and 25/25 at 1, 2 and 4 CPUs. At 8 CPUs a distinct stall interrupted the series; 2f83e22b capped scheduler prints. Closure pending. | 2026-11-11T20:04:55.434Z | 2026-11-13T14:42:08Z |
| 26 | 08 | todo | aarch64/src/proc.rs | 3133 | [re-homed legacy WINDOWS #70] aarch64 sched_loop resumes a Ready non-blocked proc via bare Resume::Return(frame) => trap_return(frame) with no note delivery boundary; a note posted while off-CPU waits for the next tick, syscall, or demand fault (deferred to Phase 8 SMP-06). | fixed | 6b9c3dfb (merged as 52874a4f) delivers notes on EL0 resume via ReturnWithNotes. 57b095bb records virtnotes, smoke and SMP stress passing twice and synctest passing on HVF and TCG. | 2026-11-22T08:30:00.000Z | 2026-12-12T12:36:27.852Z |
| 27 | 18 | unmet-truth | x86_64/src/kstack.rs | 204 | proc.rs:171 sets KSTACK_PAGES=12 (48 KiB). The host Layout uses this non-power-of-two size as alignment; line 246 still expects 32 KiB. Static review only; no x86_64 host tests run here. | fixed | a0082d1d: relaxed kstack::live::init assert to 2 MiB (fixing the 2-of-3 boot panic), changed host::layout alignment to PAGE_SIZE_4K, and updated kstack.rs and proc.rs:6355 tests for KSTACK_PAGES=12; compile-verified on x86_64 check/clippy/q35churn and x86_64-unknown-linux-gnu --tests (runtime pass awaits x86_64 host/CI). | 2026-12-15T13:17:44.000Z | 2026-12-15T13:50:00.000Z |
| 28 | 18 | unmet-truth | sys/src/libstd_r9/examples/upas-tools/src/imap.rs | 808 | SEARCH parses the UID set, but search_matches at line 817 ignores it. UID SEARCH only changes result numbering. | fixed | 8c748a77: ImapServer::search resolves and intersects UID sequence sets via resolve_set(set, true) with regression assertions in search_uid_and_expunge (upas-tools 90/90 PASS). | 2026-12-15T13:17:44.000Z | 2026-12-15T13:35:00.000Z |
| 29 | 18 | todo | sys/src/libstd_r9/examples/discover/src/lib.rs | 1100 | Reword “the signed CRL reloads”: test_mesh_roaring_crl checks R9CR parsing and peer pruning, not signature verification. | fixed | 38c8720b: reworded expect message to “the R9CR CRL payload reloads” (discover 16/16 PASS). | 2026-12-15T13:17:44.000Z | 2026-12-15T13:35:00.000Z |

````json
[
  {
    "id": 1,
    "kind": "deviation",
    "phase": "01",
    "file": ".planning/phases/01-stage-p0-cross-build-harness/witness/evidence/stop-a/mac-builder-probe.txt",
    "line": null,
    "description": "Plan 01-12 added a sixth evidence file beyond files_modified so the mac-builder VERDICT has a real EVIDENCE path",
    "status": "fixed",
    "reason": "",
    "recorded_at": "2026-11-23T05:41:27.470Z",
    "resolved_at": "2026-11-23T05:41:31.253Z",
    "milestone": "v3.0"
  },
  {
    "id": 2,
    "kind": "deviation",
    "phase": "01",
    "file": "xtask/src/gate.rs",
    "line": null,
    "description": "Task 2 (tdd=true) landed its behaviour tests with the implementation in one feat commit; no separate RED commit exists (recorded in 01-18-SUMMARY)",
    "status": "open",
    "reason": "",
    "recorded_at": "2026-11-23T11:15:31.637Z",
    "resolved_at": null,
    "milestone": "v3.0"
  },
  {
    "id": 3,
    "kind": "unrun-verify",
    "phase": "01",
    "file": "xtask/src/gate.rs",
    "line": null,
    "description": "The quick gate's KVM witness runs (green twice, force-no-rio non-zero) are queued for stop B (plan 01-22)",
    "status": "fixed",
    "reason": "01-33 Stop B3 (b8575463): both KVM runs passed and the forced no-rio control failed as expected.",
    "recorded_at": "2026-11-23T11:15:32.026Z",
    "resolved_at": "2026-12-15T13:13:00.000Z",
    "milestone": "v3.0"
  },
  {
    "id": 4,
    "kind": "deviation",
    "phase": "01",
    "file": "gates/aarch64/drive-r9.expect",
    "line": null,
    "description": "Plan 01-21's unreferenced drive-r9 rewire needed two support lines beyond path/env tokens (the R9_GATE_OUT capture expression and its mkdir) because the Harvey launcher run-r9.sh was not moved; every assertion, marker, stage and timeout is unchanged (recorded in 01-21-SUMMARY)",
    "status": "open",
    "reason": "",
    "recorded_at": "2026-11-23T12:03:50.195Z",
    "resolved_at": null,
    "milestone": "v3.0"
  },
  {
    "id": 5,
    "kind": "unrun-verify",
    "phase": "02",
    "file": "x86_64/src/syscall.rs",
    "line": null,
    "description": "The x86_64 rfork_reserved_bits_are_unsupported mask test and the RFPROC import in x86_64/src/proc.rs mod tests were not compiled or run on the Mac; first witness is the owner's x86_64 Linux host at the end-of-phase stop (D-24, plan 02-06)",
    "status": "fixed",
    "reason": "02-06 round 2: x86_64 Linux host-tests.log records rfork_reserved_bits_are_unsupported ok at 4624ea2.",
    "recorded_at": "2026-11-24T02:35:39.402Z",
    "resolved_at": "2026-12-15T13:13:00.000Z",
    "milestone": "v3.0"
  },
  {
    "id": 6,
    "kind": "stub",
    "phase": "03",
    "file": "ds/src/tpht/mod.rs",
    "line": 1,
    "description": "tpht module is a doc-only skeleton; implementation lands in plan 03-06 (DS-01..DS-05)",
    "status": "fixed",
    "reason": "03-06 implemented Feistel quotienting and FlattenedTphtShard (ca2ae40c, b05fea6f); shard tests passed at 8143473a.",
    "recorded_at": "2026-11-24T14:27:39.839Z",
    "resolved_at": "2026-12-15T13:13:00.000Z",
    "milestone": "v3.0"
  },
  {
    "id": 7,
    "kind": "stub",
    "phase": "03",
    "file": "ds/src/roaring.rs",
    "line": 1,
    "description": "roaring module is a doc-only skeleton; implementation lands in plan 03-05 (DS-06)",
    "status": "fixed",
    "reason": "",
    "recorded_at": "2026-11-24T14:27:40.129Z",
    "resolved_at": "2026-11-24T14:45:24.496Z",
    "milestone": "v3.0"
  },
  {
    "id": 8,
    "kind": "stub",
    "phase": "03",
    "file": "ds/src/setops.rs",
    "line": 1,
    "description": "setops seam is a doc-only skeleton; the four hot loops land in plan 03-05 (D-20)",
    "status": "fixed",
    "reason": "",
    "recorded_at": "2026-11-24T14:27:40.406Z",
    "resolved_at": "2026-11-24T14:45:24.771Z",
    "milestone": "v3.0"
  },
  {
    "id": 9,
    "kind": "stub",
    "phase": "03",
    "file": "ds/src/clientset.rs",
    "line": 1,
    "description": "clientset module is a doc-only skeleton; implementation lands in plan 03-05 (DS-06)",
    "status": "fixed",
    "reason": "",
    "recorded_at": "2026-11-24T14:27:40.689Z",
    "resolved_at": "2026-11-24T14:45:25.044Z",
    "milestone": "v3.0"
  },
  {
    "id": 10,
    "kind": "deviation",
    "phase": "03",
    "file": "flake.nix",
    "line": null,
    "description": "Plan 03-02 Task 2 appends $R9_MIRI_TOOLCHAIN/bin to PATH in the devshell shellHook (never prepends, so the pinned cargo/rustc are not shadowed) so the plan's literal MIRI-VERSION verify finds cargo-miri; recorded in 03-02-SUMMARY deviations",
    "status": "open",
    "reason": "",
    "recorded_at": "2026-11-24T14:32:01.421Z",
    "resolved_at": null,
    "milestone": "v3.0"
  },
  {
    "id": 11,
    "kind": "deviation",
    "phase": "3",
    "file": ".planning/phases/03-guide-phase-1-crypto-and-ds-foundations/evidence/closing-suite.md",
    "line": 112,
    "description": "Miri over the 120-second budget at phase end: MIRI-TIME closing-run-1 350 and closing-run-2 389 for 64 seeds over 29 tpht tests; no fix permitted in plan 03-10 (no source edits), reported for phase-end review",
    "status": "waived",
    "reason": "Owner accepted the latency deviation with coverage intact on 2026-11-24 (03-UAT item 3, v3.0-MILESTONE-AUDIT.md).",
    "recorded_at": "2026-11-24T17:11:56.508Z",
    "resolved_at": "2026-12-15T13:13:00.000Z",
    "milestone": "v3.0"
  },
  {
    "id": 12,
    "kind": "unmet-truth",
    "phase": "05",
    "file": "aarch64/src/proc.rs",
    "line": null,
    "description": "05-22: aarch64 -smp 2 smoke under HVF (gicv3) passes only ~50% — fork/exec-sweep corruption (wire garbage / mid-sweep stall); TCG gicv2 -smp 2 twice-consecutive green, R9_SMP=1 solid. FIXED by 339036f (the HVF kstack-handoff debug session): reschedule published a preempted proc Ready+enqueued while the CPU still ran on its kernel stack (a sibling could take traps on the same stack), and the secondary's sched loop ran IRQ-unmasked so an IRQ in the pick_next→trap_return handoff restored a scheduler-stack EL1h frame. Proc::on_cpu + the sched-loop release handoff close both; HVF -smp 2 smoke 8/8 consecutive after the fix (was 6/13), tripwire in pick_next guards the invariant",
    "status": "fixed",
    "reason": "",
    "recorded_at": "2026-11-26T14:44:09.375Z",
    "resolved_at": "2026-11-26T16:05:00.000Z",
    "milestone": "v3.1"
  },
  {
    "id": 13,
    "kind": "unrun-verify",
    "phase": "05",
    "file": "x86_64/src/platform/q35/acpi.rs",
    "line": null,
    "description": "05-11: MADT/lapic host pins compile-proven by error-diff on aarch64 dev host (x86_64 crate test harness is x86_64-host-only); assertion-level run lands on CI x86_64 runners",
    "status": "fixed",
    "reason": "Phase 5 Stop 4: the x86_64 host suite included the q35 MADT and LAPIC tests; xtask CI passed 10/10 at 307f63e.",
    "recorded_at": "2026-11-26T16:57:27.518Z",
    "resolved_at": "2026-12-15T13:13:00.000Z",
    "milestone": "v3.1"
  },
  {
    "id": 14,
    "kind": "unrun-verify",
    "phase": "05",
    "file": "x86_64/src/platform/q35/timer.rs",
    "line": null,
    "description": "05-12: tick_plan/tick_rearm host pin unchanged in behavior but the x86_64 crate test harness is x86_64-host-only (aarch64 dev host cannot compile it — 05-11's recorded constraint); assertion-level run lands on CI x86_64 runners",
    "status": "fixed",
    "reason": "Phase 5 Stop 4: the x86_64 host suite included tick_accounts_once_and_rearms; xtask CI passed 10/10 at 307f63e.",
    "recorded_at": "2026-11-26T17:59:03.744Z",
    "resolved_at": "2026-12-15T13:13:00.000Z",
    "milestone": "v3.1"
  },
  {
    "id": 15,
    "kind": "unrun-verify",
    "phase": "05",
    "file": "x86_64/src/proc.rs",
    "line": null,
    "description": "05-24 follow-up (c9d43c8): the on_cpu owner-scoped release + owned_pick_give_up cycle-guard host pins are compile-pinned on the aarch64 dev host and their logic passed a standalone extraction run, but the x86_64 crate test harness is x86_64-host-only (05-11's recorded constraint); assertion-level run lands on CI x86_64 runners",
    "status": "fixed",
    "reason": "Phase 5 Stop 4: the x86_64 host suite included both ownership and cycle-guard tests; xtask CI passed 10/10 at 307f63e.",
    "recorded_at": "2026-11-26T18:30:37.477Z",
    "resolved_at": "2026-12-15T13:13:00.000Z",
    "milestone": "v3.1"
  },
  {
    "id": 16,
    "kind": "deviation",
    "phase": "5",
    "file": "aarch64/src/proc.rs",
    "line": null,
    "description": "05-18 known limiter: written initialised-data pages stay in palloc.hash and are not freed at exec/exit (no cache-removal API); frames reclaimed only by a future explicit drop path. Keys salted per pid+exec gen so entries are unreachable; 05-21 pressure workload to decide.",
    "status": "fixed",
    "reason": "9b44557e: mark_data_dirty removes the written page from the cache so exec/exit can release it. Regression: mark_data_dirty_removes_the_page_permanently.",
    "recorded_at": "2026-11-27T00:04:51.163Z",
    "resolved_at": "2026-12-15T13:13:00.000Z",
    "milestone": "v3.1"
  },
  {
    "id": 17,
    "kind": "deviation",
    "phase": "05",
    "file": "gates/aarch64/smp-stress.expect",
    "line": 189,
    "description": "smp-stress kernel halts deterministically under 2-CPU #M readers + exec churn (InstructionAbortSameEl pc=far=0x9b7728f0); gate RED",
    "status": "fixed",
    "reason": "",
    "recorded_at": "2026-11-27T01:42:43.603Z",
    "resolved_at": "2026-11-27T04:54:13.913Z",
    "milestone": "v3.1"
  },
  {
    "id": 18,
    "kind": "deviation",
    "phase": "05",
    "file": "gates/aarch64/mem-pressure.expect",
    "line": null,
    "description": "mem-pressure passes boot/pin/re-fault but reports dropped_text=0 dropped_data=0 pinned_skipped=0 at the 8 MiB cap; cap 512 hits DataAbortSameEl far=0x20118",
    "status": "fixed",
    "reason": "667170b9, 299153e1: bounded pressure reclaimed 48 frames with zero free failures on three HVF runs and one TCG run. Pin skipping is tested on the host.",
    "recorded_at": "2026-11-27T01:42:45.572Z",
    "resolved_at": "2026-12-15T13:13:00.000Z",
    "milestone": "v3.1"
  },
  {
    "id": 19,
    "kind": "deviation",
    "phase": "05",
    "file": "gates/x86_64/mem-pressure.expect",
    "line": null,
    "description": "x86_64 mem-pressure pinned reader uses 'sleep', which the minimal chain image does not stage (needs an hsleep/manifest fix)",
    "status": "fixed",
    "reason": "12d6a97f added the mempressure image; 0d3aaac9 replaced the sleep workload with a bounded hseq/hsort burst. KVM passed at 5246d5a.",
    "recorded_at": "2026-11-27T01:42:45.875Z",
    "resolved_at": "2026-12-15T13:13:00.000Z",
    "milestone": "v3.1"
  },
  {
    "id": 20,
    "kind": "unrun-verify",
    "phase": "05",
    "file": ".planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-21-PLAN.md",
    "line": null,
    "description": "05-21 clippy legs + Miri not run and x86_64 stress/pressure gates deferred to CI TCG/owner KVM (aarch64 macOS host cannot run x86_64 grub-mkrescue/authdomain venue)",
    "status": "fixed",
    "reason": "",
    "recorded_at": "2026-11-27T01:42:46.198Z",
    "resolved_at": "2026-11-27T04:54:17.218Z",
    "milestone": "v3.1"
  },
  {
    "id": 21,
    "kind": "unrun-verify",
    "phase": "05",
    "file": ".github/workflows/gates.yml",
    "line": null,
    "description": "05-21: the x86_64 live stress/pressure legs (boot-r9-smp-stress-x64, boot-r9-mem-pressure-x64) are wired into CI TCG and the full xtask tier but cannot run on this aarch64 macOS host (Linux-only grub-mkrescue/authdomain venue); first live run lands on CI and the owner's 2-core KVM host at Owner Stop 4 (D-33)",
    "status": "fixed",
    "reason": "Phase 5 Stop 4 sections 3–4: both gates passed on x86_64 KVM at 5246d5a; gates CI passed 19/19 at 307f63e.",
    "recorded_at": "2026-11-27T04:54:17.547Z",
    "resolved_at": "2026-12-15T13:13:00.000Z",
    "milestone": "v3.1"
  },
  {
    "id": 22,
    "kind": "deviation",
    "phase": "13",
    "file": "xtask/manifests/amd64/chain.toml",
    "line": null,
    "description": "ventitest chain staging withheld: the image engine rejects the owner's single-file source=\"tree\" licence entry; the owner chooses the staging mechanism",
    "status": "fixed",
    "reason": "",
    "recorded_at": "2026-12-12T02:52:31.974Z",
    "resolved_at": "2026-12-12T02:59:38.243Z",
    "milestone": "v3.2"
  },
  {
    "id": 23,
    "kind": "unrun-verify",
    "phase": "13",
    "file": "nix/gates/venti-scale-x64.sh",
    "line": null,
    "description": "boot-r9-venti-scale-x64 live leg not run: this host is aarch64-darwin and the app is x86_64-linux (GATE-VENUE not-linux); the tick waits for CI or an x86_64-linux venue",
    "status": "waived",
    "reason": "Owner D-35 (2026-12-12): no hardware backs a 300 TiB image, and CI must stay fast and cheap — the 300 TiB/1 TiB gate is manual-only, its CI job is removed, and STOR-09/11/12 stay unticked until a capable venue runs it.",
    "recorded_at": "2026-12-12T03:11:44.325Z",
    "resolved_at": "2026-12-12T03:26:04.310Z",
    "milestone": "v3.2"
  },
  {
    "id": 24,
    "kind": "deviation",
    "phase": "08",
    "file": "sys/src/cmd/rc/exec.c",
    "line": null,
    "description": "[re-homed legacy WINDOWS #49] 08-09: rc's argv-stack-underflow flake residual — 'pushword but no argv!' + abort fired inside baked fixtures (netip-loopback.rc's udp spin; netip-static.rc's captures) AND in the plain 05-12 smoke's typed echo stage, on gicv3+hvf only (2/~6 HVF runs today; 0 TCG runs across the phase's whole gate history; the 06-07 Xbackq fix covered the top-level case — the residual fires in other op sequences; the aborted child's exit status prints <bad utf8>). Pre-existing class, HVF-timing-exposed; the CI/truth venue is TCG. Recorded in the phase's deferred-items.md",
    "status": "fixed",
    "reason": "Re-homed from frozen .planning/legacy/WINDOWS.md #49 and CLOSED 2026-12-12 (Phase 8 SMP-06 hygiene): root-caused and fixed across TTBR0/TTBR1 isb (cb9cde3), dsb ishst + TLBI (57e2952), rfork_copy D-cache clean + I-cache invalidation (79c55b1), deterministic boot-time 64/64 TextCopy I-cache selftest (46a5c87), and SMP-2 kstack ownership (339036f); zero fork-child stale-instruction fires across Phase 9 HVF std/suite gates (29/29) and Phase 6 HVF multi-VM mesh gates. Reopener: any fork-child stale-instruction or rc argv fault in the Phase 8 SMP-05 full HVF series (see .planning/phases/08-smp-scale-out-and-deferred-verification/08-WINDOWS-TRIAGE.md).",
    "recorded_at": "2026-11-06T06:30:00.000Z",
    "resolved_at": "2026-12-12T04:00:00.000Z",
    "milestone": "v3.2"
  },
  {
    "id": 25,
    "kind": "deviation",
    "phase": "08",
    "file": "nix/gates/stress-r9-net-x64.sh",
    "line": null,
    "description": "[re-homed legacy WINDOWS #66] x86_64 silent triple fault under 8-way concurrent bulk transfer (~8%/run at r9 8f3ff11, 2026-11-13; instrument: boot-r9-stress-x64); owner ruled 2026-11-22 to fix on an x86_64 KVM host venue (Phase 8 SMP-06).",
    "status": "waived",
    "reason": "Neil Skinner ratified the waiver on 2026-11-13. 08-X8664-REVIEW.md: KVM passed 25/25, 50/50 and 25/25 at 1, 2 and 4 CPUs. At 8 CPUs a distinct stall interrupted the series; 2f83e22b capped scheduler prints. Closure pending.",
    "recorded_at": "2026-11-11T20:04:55.434Z",
    "resolved_at": "2026-11-13T14:42:08Z",
    "milestone": "v3.2"
  },
  {
    "id": 26,
    "kind": "todo",
    "phase": "08",
    "file": "aarch64/src/proc.rs",
    "line": 3133,
    "description": "[re-homed legacy WINDOWS #70] aarch64 sched_loop resumes a Ready non-blocked proc via bare Resume::Return(frame) => trap_return(frame) with no note delivery boundary; a note posted while off-CPU waits for the next tick, syscall, or demand fault (deferred to Phase 8 SMP-06).",
    "status": "fixed",
    "reason": "6b9c3dfb (merged as 52874a4f) delivers notes on EL0 resume via ReturnWithNotes. 57b095bb records virtnotes, smoke and SMP stress passing twice and synctest passing on HVF and TCG.",
    "recorded_at": "2026-11-22T08:30:00.000Z",
    "resolved_at": "2026-12-12T12:36:27.852Z",
    "milestone": "v3.2"
  },
  {
    "id": 27,
    "kind": "unmet-truth",
    "phase": "18",
    "file": "x86_64/src/kstack.rs",
    "line": 204,
    "description": "proc.rs:171 sets KSTACK_PAGES=12 (48 KiB). The host Layout uses this non-power-of-two size as alignment; line 246 still expects 32 KiB. Static review only; no x86_64 host tests run here.",
    "status": "fixed",
    "reason": "a0082d1d: relaxed kstack::live::init assert to 2 MiB (fixing the 2-of-3 boot panic), changed host::layout alignment to PAGE_SIZE_4K, and updated kstack.rs and proc.rs:6355 tests for KSTACK_PAGES=12; compile-verified on x86_64 check/clippy/q35churn and x86_64-unknown-linux-gnu --tests (runtime pass awaits x86_64 host/CI).",
    "recorded_at": "2026-12-15T13:17:44.000Z",
    "resolved_at": "2026-12-15T13:50:00.000Z",
    "milestone": "v4.0"
  },
  {
    "id": 28,
    "kind": "unmet-truth",
    "phase": "18",
    "file": "sys/src/libstd_r9/examples/upas-tools/src/imap.rs",
    "line": 808,
    "description": "SEARCH parses the UID set, but search_matches at line 817 ignores it. UID SEARCH only changes result numbering.",
    "status": "fixed",
    "reason": "8c748a77: ImapServer::search resolves and intersects UID sequence sets via resolve_set(set, true) with regression assertions in search_uid_and_expunge (upas-tools 90/90 PASS).",
    "recorded_at": "2026-12-15T13:17:44.000Z",
    "resolved_at": "2026-12-15T13:35:00.000Z",
    "milestone": "v4.0"
  },
  {
    "id": 29,
    "kind": "todo",
    "phase": "18",
    "file": "sys/src/libstd_r9/examples/discover/src/lib.rs",
    "line": 1100,
    "description": "Reword “the signed CRL reloads”: test_mesh_roaring_crl checks R9CR parsing and peer pruning, not signature verification.",
    "status": "fixed",
    "reason": "38c8720b: reworded expect message to “the R9CR CRL payload reloads” (discover 16/16 PASS).",
    "recorded_at": "2026-12-15T13:17:44.000Z",
    "resolved_at": "2026-12-15T13:35:00.000Z",
    "milestone": "v4.0"
  }
]
````
