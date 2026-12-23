# Roadmap: r9

## Overview

r9 is already a Rust kernel that boots Harvey's C userland to a shell, CPU server and rio on QEMU q35. This roadmap takes it from there to a self-hosting system with Harvey archived. v3.0 built the cross-build harness (Stage P0), the design lock, `crypto/` and `ds/`, and the `9P2000.aead` wire. From here the order follows the owner's v3.0 documents of 2026-11-25: a minimal two-CPU SMP bring-up first (opened by five course-correction tasks), then the distributed 9P extensions and discovery, process lifecycle and the riscv64 sync, SMP scale-out, the native `std` (`libstd_r9`), the Harvey userland port (Track P), storage, graphics and the self-hosting toolchain, and a last phase that archives Harvey.

**Rescope of 2026-11-25.** The owner's documents `docs/plan_r9_architecture_code_compendium_v3_0.md` and `docs/r9_implementation_guide_for_agentic_developers_v3_0.md` supersede the earlier guide and compendium. Software cryptographic memory is dropped (hardware MMU isolation only); `FidTable` moves to a sharded generational slab; SMP is pulled forward; Harvey's C compilers and classic APE are not ported to Rust. No phase may reintroduce software RAM encryption, `PKEY`/`WRPKRU` page-fault hooks, or Rust rewrites of `6c`/`6a`/`6l`; a proposed deviation needs a recorded owner decision first. The planning written for the old Phase 5 is archived under `.planning/milestones/superseded/`.

Phase order is the owner's plan and overrides any order inferred from the source documents. GSD phase numbers are sequential integers and keep their slots across the rescope; each phase title keeps a source label so it traces back. "Guide Phase N" now means the v3.0 guide's numbering.

| GSD phase | Source label (v3.0 guide) | | GSD phase | Source label |
|-----------|---------------------------|-|-----------|--------------|
| 1 | Stage P0 | | 9 | Milestone STD |
| 2 | Guide Phase 0 | | 10 | Track P, Stage P1 |
| 3 | Guide Phase 1 | | 11 | Track P, Stage P2 |
| 4 | Guide Phase 2 | | 12 | Track P, Stage P3 |
| 5 | Guide Phase 3 (Early SMP) and the Phase 0-2 delta | | 13 | Guide Phase 6 |
| 6 | Guide Phase 4 | | 14 | Guide Phase 7 |
| 7 | Guide Phase 5 | | 15 | Guide Phase 8 |
| 8 | SMP scale-out (owner, 2026-11-25) | | 16 | Final (Harvey retirement) |

Structure note: the standard granularity band (4-6 phases) would compress this, but the owner's plan fixes the 16-phase structure. Phase 10 (Track P kernel devices) may run concurrently with Phases 6 and 7; Phases 11 and 12 wait for `libstd_r9` (complete). The two **Parallel Tracks** below (`r9term` Android Terminal & Mesh Enrollment; Sovereign RBAC & `roads` Federated Identity) are decoupled userland/host workspaces that may also execute **in parallel** with Phases 6 Waves 2–4, 7–8, and 10–14 once their named Phase 6 Wave 1 prerequisites are landed. Phases 10 to 12 are expected to split into many plans.

## Milestones

- ✅ **v3.0 Cross-Build Harness and Wire Foundations** - Phases 1-4 (shipped 2026-11-25)
- 🚧 **v3.1 Early SMP and Cluster Fabric** - Phases 5-7 (Phase 5 complete; Phase 6 13/14 complete; Phase 7 `PROC-04` complete, `riscv64` remaining)
- 🚧 **v3.2 SMP Scale-Out and Native std** - Phases 8-9, 17 (Phases 9 & 17 complete; Phase 8 `-smp 8` soak & HVF series remaining)
- ✅ **v3.3 Harvey Userland Port (Track P)** - Phases 10-12 (code complete on `main`; `0` `HARVEY_REMAINING`; x86_64 Linux golden gate re-run pending venue)
- 🚧 **v3.4 Storage and Graphics** - Phases 13-14 (storage engine & 2D GPU complete; minimega `PERM-01..05`, manual 300 TiB gate, & Venus 3D `GFX-05` remaining)
- 🚧 **v4.0 Self-Hosting and Harvey Retirement** - Phases 15-16, 18 (Phase 16 in-repo cutover & Phase 18 post-retirement audit complete; Phase 15 `SELF-03`/`SELF-05` complete, native self-hosting `SELF-01/02/04/06` remaining)
- **v4.1 Datacenter Discovery, Binary Wire Producers, Telescope & Modern Shell** - Phases 19-20 (planned: Phase 19 `SITE-01`, `OBIN-01`, `TELE-01`; Phase 20 `SHL-01`..`SHL-05` modern `rc`, 24-bit/Nerd Font terminal, native `r9-starship`)
- **v4.2 9P2000.aead Resilience Program** - Phases 21-30 (Phases 21-27 — P0, P1, P2, P3, P4A, P4B, P5A — complete on `aead/integration`; Phases 28-30 planned/in progress; `AEAD-01`..`AEAD-10`; P6B shared-file reconstruction is future work awaiting a separately locked manifest specification)

Milestone numbering continues from the closed Harvey-rooted milestone v2.1.

## Phases

**Phase Numbering:**
- Integer phases (1, 2, 3): planned milestone work
- Decimal phases (2.1, 2.2): urgent insertions (marked INSERTED)

<details>
<summary>✅ v3.0 Cross-Build Harness and Wire Foundations (Phases 1-4) — SHIPPED 2026-11-25</summary>

**Milestone Goal:** The golden invariant is an r9-owned gate, Harvey is a read-only supply of C artifacts that Rust replaces one at a time, the design decisions are locked, and the `crypto/`, `ds/` and `9P2000.aead` wire foundations exist and are pinned by host tests.

- [x] **Phase 1: Stage P0 - Cross-Build Harness** - 34/34 plans — completed 2026-11-23
- [x] **Phase 2: Guide Phase 0 - Design Lock and rfork Flag Reservation** - 6/6 plans — completed 2026-11-24
- [x] **Phase 3: Guide Phase 1 - crypto/ and ds/ Foundations** - 13/13 plans — completed 2026-11-24
- [x] **Phase 4: Guide Phase 2 - 9P2000.aead Transport and FidTable** - 25/25 plans — completed 2026-11-25

**Archive:** [ROADMAP](milestones/v3.0-ROADMAP.md) · [REQUIREMENTS](milestones/v3.0-REQUIREMENTS.md) · [AUDIT](milestones/v3.0-MILESTONE-AUDIT.md)

78 plans, 180 tasks, 38/38 requirements complete. UAT: 112/112 on Phase 4, 3/3 on Phases 2 and 3. Phase 1 was verified by its own report and the owner witness stops (infrastructure phase, no UAT).

</details>

### 🚧 v3.1 Early SMP and Cluster Fabric (In Progress)

**Milestone Goal:** `main` is green and aligned with the v3.0 documents, the kernel schedules on two CPUs on both architectures with its shared structures proven under real concurrency, the cluster can share leased state and discover its own services, and note delivery is stack-safe with riscv64 brought back in step.

- [x] **Phase 5: Guide Phase 3 - Early SMP, Course Correction and Memory Pools** *(27 of 27 plans executed; Owner Stop 4 approved complete 2026-12-01, `.planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-OWNER-STOP-4.md`)* - five course-correction tasks and the audit follow-ups first, then two-CPU bring-up on virt and q35 with fine-grained locking, per-CPU run queues and TLB shootdown, then demand loading, the Roaring page pools with a page-dropping evictor, the TPHT page cache, SIMD set kernels, and the 2-CPU stress gate
- [ ] **Phase 6: Guide Phase 4 - Distributed 9P Extensions and Service Discovery** - multi-lane `9P2000.aead` wire (Header MAC, `FrameFlags`, `MeshRouteHeader`, 36B `StatelessCap`), `Noise_IKpsk2` + `MeshCert` + Roaring CRLs + `domctl`, `exportfs` / TCP `devmnt` / two-VM `virtio-net` harness, prefix-atomic compound, bidirectional streams, per-client fenced leases, soft union mounts, legacy gateway, signed `MeshBeaconV1` discovery (`30s`/`330s` multi-path lifecycle), and `BulkPage` sealed-frame demand pager (last)
- [ ] **Phase 7: Guide Phase 5 - Process Lifecycle, Stack-Safe Notes and riscv64 Sync** - checked stack-bound note delivery, riscv64 at parity with `port::rfork` and the SMP traits *(PROC-04 landed 2026-12-12 on `phase-07/stack-safe-notes` at `9503682a` + `a78a23dc`, `07-PROC-04-SUMMARY.md`; RV-01/RV-02 are on `main` at `bf19de21` and `3a6c99ac`)*

#### Phase 5: Guide Phase 3 - Early SMP, Course Correction and Memory Pools
**Goal**: `main` is green and matches the v3.0 documents, and r9 schedules on two CPUs on x86_64 q35 and aarch64 virt with per-CPU state, interrupt-safe locking and TLB shootdown, so that every concurrent structure is exercised under real multi-core interrupts before the distributed and storage work is built on it.
**Depends on**: Phase 4
**Requirements**: CORR-01, CORR-02, CORR-03, CORR-04, CORR-05, DEBT-01, DEBT-02, DEBT-03, DEBT-04, DEBT-05, SMP-01, SMP-02, SMP-03, SMP-04, SMP-07, SMP-08, SMP-09, SMP-11, SMP-12, SMP-13, MEM-07, MEM-08, MEM-10, MEM-14, MEM-15, MEM-16, MEM-17, MEM-18
**Success Criteria** (what must be TRUE):
  1. CI on `main` is green; `boot-iso` builds as a pure derivation with no `outputHash` to maintain; `cargo xtask test` runs `test-9p` and the xtask tests; and the policy documents, the lint contract and `UNSAFE-AUDIT.md` describe the unsafe boundary as it is in the tree, with `x86_64` under the deny lint.
  2. `FidTable` is a sharded generational slab in safe Rust on a generic `ds/src/slab.rs`, with a server-assigned 8-byte `StatefulHandle` that is never all zero, lock-free seqlock slots whose `resolve` reads one cache line and returns a consistent snapshot, and the owning-client check kept; no `FlattenedTphtShard`, no table-wide insert lock and no all-shard probe remain in it; every `cargo xtask test-9p` leg is green; `ds/src/tpht/` is untouched. `RFCKEY`, `RFROBASE` and `RFRANDMEM` no longer exist and `RFNOLEGACY` is bit 18 in `port::rfork` and the generated header.
  3. Under `-smp 2`, both CPUs reach the scheduler loop on QEMU virt (aarch64, brought up first) and q35 (x86_64), each with its own per-CPU state and its own run queue, an idle CPU steals work from the other, no big kernel lock exists, every lock has a rank that debug and gate builds enforce, and every existing gate runs green at `-smp 2` with one `-smp 1` smoke leg kept per architecture.
  4. A two-CPU stress gate runs a user workload on both CPUs through a `9P2000.aead` mount served by the real `FidTable` (an in-kernel loopback server started only by a boot switch) plus exec churn through the TPHT page cache, with timer interrupts across both CPUs, and finishes with no deadlock; a watchdog would name a stuck CPU and lock; a TLB shootdown reaches the other CPU; every new kernel boot gate runs with `-smp 2` on both architectures.
  5. The page allocator keeps Roaring clean, dirty and pinned pools in which a pinned frame is never an eviction candidate, `SuperpageResidency` is exactly 64 bytes, and every `port/` path that holds user memory across a sleep pins its frames through a guard; all of it safe under two CPUs and none of it cryptographic.
  6. Both architectures load image pages on demand, map user text read-only and track dirty pages; the evictor, live in every boot, drops text and unwritten initialised-data pages under pressure and they fault back intact through the TPHT page cache, shown by a small-memory `-smp 2` gate on both architectures; the Roaring set kernels run AVX2 or NEON where the CPU has it with outputs identical to the scalar path; and x86_64 saves user FP state with XSAVE where AVX is enabled and with FXSAVE elsewhere.
**Plans:** 27/27 plans executed — Phase 5 approved complete by the owner 2026-12-01 (stop 4 cleared: the aarch64 HVF series passed; `.planning/phases/05-…/05-OWNER-STOP-4.md`, its last section)

Plans:
**Wave 1**
- [x] 05-01-PLAN.md — Repair CI (`drawterm-gate.expect` `global env`, unmask all 7 gate jobs), pure `boot-iso` derivation, and `cargo xtask test` wiring (`CORR-01`, `CORR-02`, `DEBT-01`)

**Wave 2** *(blocked on Wave 1 completion)*
- [x] 05-02-PLAN.md — `rfork` bit cleanup (`RFNOLEGACY = 1<<18`), v3.0 threat model sync, and Phase 4 validation/evidence closure (`CORR-04`, `DEBT-02`, `DEBT-03`, `DEBT-05`)
- [x] 05-03-PLAN.md — Document all 7 `aarch64` and first 24 `x86_64` undocumented `unsafe` sites (`CORR-05` Part A)
- [x] 05-05-PLAN.md — Generic `#![forbid(unsafe_code)]` Boehm seqlock slab in `ds/src/slab.rs` and `DEBT-04` TPHT production bank sizing (`CORR-03`, `DEBT-04`)

**Wave 3** *(blocked on Wave 2 completion)*
- [x] 05-04-PLAN.md — Complete `x86_64` workspace deny-lint opt-in, `UNSAFE-AUDIT.md` reconciliation, `lintcontract` R6, and CI clippy legs (`CORR-05` Part B)

**Wave 4** *(blocked on Wave 3 completion)*
- [x] 05-06-PLAN.md — Refactor `port/src/fid.rs` onto `ds::slab`, update `aead_link.rs`, D-13 three-place amendments, `CORR-05` policy doc sync, and **Owner Stop 1** (`CORR-03`, `CORR-05`)

**Wave 5** *(blocked on Wave 4 completion)*
- [x] 05-07-PLAN.md — Portable SMP primitives (`port/src/{smp,mcslock,globalalloc}.rs` & arch `allocator.rs`): `IrqSpinLock`, `LockRank` table, `#[cfg(debug_assertions)]` watchdog, spin-poll `ShootdownCoordinator`, and SMP-safe `GlobalQuickAlloc` (`SMP-02`, `SMP-03`, `SMP-07`, `SMP-12`)

**Wave 6** *(blocked on Wave 5 completion)*
- [x] 05-08-PLAN.md — Per-CPU work-stealing `RunQueues` (`port/src/sched.rs`), `FidTable` CPU-ID routing, and `port/` `BusyCell` & lost-wakeup fixes (`SMP-03`, `SMP-11`)

**Wave 7** *(blocked on Wave 6 completion)*
- [x] 05-09-PLAN.md — `aarch64` 2-CPU hardware bring-up: `TPIDR_EL1` `PerCpu`, `mod smp`, `l.S` `secondary_start`, `trap.S` migration, PSCI `CPU_ON` (incl. `INVALID_PARAMETERS` `-smp 1` handling), and GICv2/v3 SGIs (`SMP-02`, `SMP-04`, `SMP-07`)

**Wave 8** *(blocked on Wave 7 completion)*
- [x] 05-10-PLAN.md — `aarch64` single-CPU static & IRQ-shared audit (`proc`, `syscall`, `fpu`, `pagealloc`, `pl011` `CONS_RX`, `pci` `VIRTIO_NET`) and `RunQueues` + `wake_pending` wiring (`SMP-02`, `SMP-03`, `SMP-11`)
- [x] 05-23-PLAN.md — Regenerate committed `aarch64/lib/virt-gicv{2,3,2-lowecam}.{dts,dtb}` with `-smp 2` so `/cpus` declares `cpu@0` and `cpu@1` (`SMP-04`, `SMP-09`)

**Wave 9** *(blocked on Wave 8 completion)*
- [x] 05-22-PLAN.md — `aarch64` CPU 1 PSCI bring-up, per-CPU timers, SGI 0/1 dispatch, `R9_SMP`-aware `smoke-r9.expect`, and `-smp 2` HVF+TCG boot (`SMP-04`, `SMP-07`, `SMP-09`, `SMP-12`)

**Wave 10** *(blocked on Wave 9 completion)*
- [x] 05-11-PLAN.md — `x86_64` 2-CPU hardware bring-up: ACPI MADT type-0/9, dual xAPIC/x2APIC ICR (`mfence; lfence`), `ap_trampoline.S`, `mod smp`, `%gs:0` `Mach`, and canonical `intrspecial` (`SMP-01`, `SMP-02`, `SMP-07`)

**Wave 11** *(blocked on Wave 10 completion)*
- [x] 05-12-PLAN.md — `x86_64` single-CPU static & IRQ-shared audit (`proc`, `syscall`, `fpu`, `pagealloc`, `pci` `0xCF8/0xCFC` + `VIRTIO_NET`, `uart16550`), `RunQueues` + `wake_pending`, `ap_main` init, per-CPU LAPIC timer, and boot shootdown self-check (`SMP-01`, `SMP-02`, `SMP-03`, `SMP-07`, `SMP-11`, `SMP-12`)

**Wave 12** *(blocked on Wave 11 completion)*
- [x] 05-13-PLAN.md — Migrate remaining `aarch64` gates, both `nix/gates/boot-r9*.sh` launchers, and first 3 `x86_64` smoke gates to `-smp 2` default with `R9_SMP` override (`SMP-01`, `SMP-04`, `SMP-09`)
- [x] 05-24-PLAN.md — Migrate 7 core `x86_64/lib/config_q35*.toml` profiles (incl. CI `boot-test-x86-64` configs) to `smp = 2` (`SMP-01`, `SMP-09`)
- [x] 05-25-PLAN.md — Migrate remaining 2 `x86_64/lib/config_q35*.toml` and first 5 `aarch64/lib/config_virt*.toml` profiles to `smp = 2` (`SMP-01`, `SMP-04`, `SMP-09`)
- [x] 05-26-PLAN.md — Migrate remaining 7 `aarch64/lib/config_virt*.toml` profiles to `smp = 2` (`SMP-04`, `SMP-09`)

**Wave 13** *(blocked on Wave 12 completion)*
- [x] 05-14-PLAN.md — Migrate remaining 7 `x86_64` gates to `-smp 2`, wire 1 `-smp 1` smoke leg/arch in CI, run `aarch64` quick pass, and **Owner Stop 2** (`SMP-01`, `SMP-04`, `SMP-09`)

**Wave 14** *(blocked on Wave 13 completion)*
- [x] 05-15-PLAN.md — `x86_64` CPUID-gated AVX/XSAVE (832B `FpState`, wired into BSP & AP in `main.rs`) + `qemu64` FXSAVE fallback, CI TCG AVX2 leg, and **Owner Stop 3** (`MEM-18`)

**Wave 15** *(blocked on Wave 14 completion)*
- [x] 05-16-PLAN.md — Portable Roaring `PageAlloc` pools + ~15% High-Water Pager, 64B `SuperpageResidency`, and Flattened-TPHT `palloc.hash` `PageCache` (`MEM-07`, `MEM-08`, `MEM-16`)

**Wave 16** *(blocked on Wave 15 completion)*
- [x] 05-17-PLAN.md — Roaring AVX2 & NEON inline-asm kernels (`ds/src/setops_simd.rs`) behind `ds/src/setops.rs` + `port::setops` R4 boundary + `fpu::with_simd()` + `lintcontract` R3 (`MEM-17`)

**Wave 17** *(blocked on Wave 16 completion)*
- [x] 05-18-PLAN.md — `aarch64` RO shared text via `palloc.hash`, `pagealloc.rs` Roaring pools, write-protect dirty tracking, live evictor, and `UserSlice`/`UserSliceMut` RAII `PinGuard` with EL1 promotion (`MEM-07`, `MEM-10`, `MEM-15`, `MEM-16`)

**Wave 18** *(blocked on Wave 17 completion)*
- [x] 05-19-PLAN.md — `x86_64` full demand loading (`#PF` pager), `pagealloc.rs` Roaring pools, RO shared text, race-free `PTE_D` atomic-swap evictor, and `UserSlice`/`UserSliceMut` RAII `PinGuard` (`MEM-07`, `MEM-10`, `MEM-14`, `MEM-15`, `MEM-16`)

**Wave 19** *(blocked on Wave 18 completion)*
- [x] 05-20-PLAN.md — Boot-switch `aeadloop=1` in-kernel `9P2000.aead` loopback server on real `FidTable` (`SMP-13`)

**Wave 20** *(blocked on Wave 19 completion)*
- [x] 05-27-PLAN.md — Author `-smp 2` stress (`SMP-08`) & small-memory pressure (`MEM-15`) expect scripts + `nix/gates/*.sh` wrappers (`fdtput` `R9_BOOTARGS` on `aarch64`, `r9-iso-builder --append` on `x86_64`) (`SMP-08`, `SMP-09`, `MEM-10`, `MEM-15`, `MEM-16`, `MEM-17`)

**Wave 21** *(blocked on Wave 20 completion)*
- [x] 05-21-PLAN.md — Wire stress & pressure Nix apps, `xtask`, and CI jobs on both arches, run `aarch64` HVF+TCG twice consecutively, and **Owner Stop 4** (`SMP-08`, `SMP-09`, `MEM-10`, `MEM-15`, `MEM-16`, `MEM-17`)
  *Executed (its blockers resolved 2026-11-27; ticked 2026-11-29): the stress and pressure apps, their xtask plumbing and the CI jobs are wired on both architectures (`boot-r9-smp-stress`, `boot-r9-mem-pressure`, `boot-r9-smp-stress-x64`, `boot-r9-mem-pressure-x64`), green on CI and under KVM on the Linux host; the aarch64 TCG legs pass there (six gates, 2026-11-29).  What the plan leaves to the owner at the stop: the aarch64 HVF runs on the Mac, the review of the cumulative `port/src` diff, and the approval.  The stop's package is `05-OWNER-STOP-4.md` in the phase's directory.  Closed beside the stop, at the owner's word: the lock fix for Miri, the x86_64 large-memory legs, and the four scale leftovers (`.planning/SCALE-AUDIT.md` section 10).
**Open questions**: Settled at the phase discussion on 2026-11-25; the decisions are D-01 to D-35 in `.planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-CONTEXT.md`. Order: course correction and audit follow-ups, then SMP on aarch64 and x86_64, then the memory work. The phase is planned in one pass with four owner stops (after the course correction; after SMP; after the AVX/XSAVE change; at phase end); the `port/src` diff-first rule is waived for this phase with the cumulative diff reviewed at each stop. CI is the per-commit check for x86_64 and the SMP and stress gates also run under KVM on the owner's x86_64 Linux host at stops 2 to 4. Still to verify before planning: what is actually red at `900f58b`. `boot-iso` becoming a pure derivation changes the owner's byte-change rule: once it lands, green CI on the commit is the check for an x86_64 kernel byte change and no hash is committed; the old rule holds until then. An aarch64 kernel byte change gets the quick pass. For research to confirm: that the fence-paired seqlock is sound in safe Rust on all three architectures; how a dropped shared text page is unmapped from every address space; which `port/` paths sleep while holding user memory; whether CI can run an AVX2 CPU model under TCG in acceptable time. From the superseded Phase 5 research, to re-verify: `x86_64/` has 32 undocumented `unsafe` blocks in 9 files and aarch64 has 7; the x86_64 table in `UNSAFE-AUDIT.md` names files that no longer exist; `xtask/src/test9p.rs` pins the leg count; neither architecture tracks dirty pages; the page-in paths panic on allocation failure; `UserSlice` holds nothing that could release a pin. More than two CPUs, the full arm64 HVF series and the WINDOWS items are Phase 8. Deferred: the geometric chunk spine for slab shards (owner design, Phase 6 or later).

#### Phase 6: Guide Phase 4 - Distributed 9P Extensions and Service Discovery
**Goal**: Cluster nodes mutually authenticate via `Noise_IKpsk2` + Ed25519 `MeshCert`s + Roaring CRLs (`factotum` + `domctl`), speak multi-lane `9P2000.aead` over `exportfs` and TCP/mesh `devmnt`, run prefix-atomic compound operations, stream bidirectional data with flow control, cache shared files under per-client fenced leases, mount partition-isolated unions in parallel, interoperate with legacy 9P peers, discover each other's services via signed `MeshBeaconV1` beacons, and demand-decrypt `BulkPage` DMA frames on fault.
**Depends on**: Phase 5; and Phase 9, which runs first (owner, 2026-11-29: the Rust std is built before this phase and factotum is its first consumer)
**Requirements**: DIST-01, DIST-02, DIST-03, DIST-04, DIST-05, DIST-06, DIST-07, DIST-08, DIST-09, DIST-10, DIST-11, DIST-12, DIST-13, DIST-14, DIST-15, DIST-16 (plus USER-05 pulled forward from Phase 12 by D-03)
**Success Criteria** (what must be TRUE):
  1. Multi-lane `9P2000.aead` wire (`Control`/`Metadata`/`BulkPage`) verifies the 16B Header MAC before frame allocation, enforces `AFID_REKEY = 0xFFFF_FFFD` / `FID_CURRENT = 0xFFFF_FFFE` and server callback tags `0x8000..=0xFFFE`, validates 36B `StatelessCap`s, and passes the RFC Appendix A.2 and `docs/factotum-mesh-bringup.md` §15 wire/lane/replay gate pins.
  2. Two `-smp 2` VMs connected over an unprivileged `virtio-net` UDP socket bus mutually authenticate with 1-RTT `Noise_IKpsk2` + 152B `MeshCert` via Rust `factotum`, enforce `revoked.roar` Roaring CRLs in O(1) (`domctl` generating CA/certs/CRLs), mount `/n/remote` from `exportfs`, and execute an ELF64 `libstd_r9` binary on both `x86_64` and `aarch64`.
  3. A prefix-atomic `Tcompound` script (walk, open, read) stops at the first error with the correct `num_completed`; bidirectional `Tstream`/`Rstream` (20B `StreamParamBlock`) never exceeds granted credit and resumes across interruption; three readers cache a leased file with no heap-allocated `ClientSet` and zero network packets on repeat reads; a writer triggers `Tlease_revoke` on `MeshLane::Control` to exactly the other readers, fences only an unresponsive `client_id` after the 5 s timeout without dropping the pooled connection, and passes under two CPUs; `MNT_MESH_SOFT` union mounts bypass degraded peers on `EXT_DEADLINE` expiry.
  4. A plan9port / 9front client mounts through the legacy bounce gateway (`port/src/legacy_9p.rs`, bounce frames zeroized + `CLFLUSHOPT` / `DC CIVAC + DSB ISH`), and a process created with `rfork(RFNOLEGACY)` (bit 18) cannot bind, mount, walk or inherit `CHAN_UNTRUSTED_WIRE` channels.
  5. Signed 208-byte `MeshBeaconV1` (`R9MSH1`) beacons from `cmd/beacon` populate `/srv/{node_hex}_{res_class}_{res_instance}` and `/n/dom/{domain}/services/{res_class}/{res_instance}/{node_hex}` via `cmd/discover` over IPv4, IPv6, and mesh overlay relays; after 30 s of silence `.status` reads `unhealthy`, `healthy_replicas` clears, and the channel stays open (alternate-route probes restore `healthy` without re-keying); beyond 330 s `/srv` and `/n/dom` entries are removed and capability grants zeroized.
  6. Last in the phase (after live sessions exist, owner 2026-12-06 `09-CONTEXT.md` D-21): `ds/src/aead_pager.rs` (`#![forbid(unsafe_code)]`), `port/src/pager_bridge.rs`, and `{x86_64,aarch64}/src/aead_fault.rs` lazily decrypt `BulkPage` DMA frames at ChaCha20 counter `1 + 64i` on fault (single decrypt under `RFMEM | RFSTACK` contention, retiring-generation drain before `Trekey` scrub, SIMD registers scrubbed before return).
**Plans**: 13 of 14 executed (`06-01`..`06-07` and `06-09`..`06-14` complete, including `06-13` live discovery `80159e1f` and `06-14` `BulkPage` sealed-frame demand pager `adbc593f`/`4f98b7b1`; `06-08` certified `x86_64` `DIST-15` Part B leg open; `06-PLAN-INDEX.md` carries the handoff guide, dependency DAG, standing guardrails, and wave/stop rules):

**Wave 0 — Close `USER-05` on `aarch64`**
- [x] 06-01-PLAN.md — Rust `factotum` (`USER-05`, D-03, x86_64): `#![forbid(unsafe_code)]` core (`des`, `cap`, `wire`, `ndb`, `attr`, `keyring`, `pass`/`p9sk1`/`p9any`, `rpc`, `fs` over `r9-9p`), thin r9 shell, `factotumtest` leg 4l, and manifest swap replacing `/amd64/bin/hfactotum` across `cpu`, `auth`, `services`, `tier` (zero kernel bytes; `aarch64` staged in 09-14)
  *Executed and landed on `main` (2026-12-08, fast-forward over `2dd55ae`, pushed at the owner's word; zero kernel bytes changed; the landing pass `verify-all.sh`, which the owner's word held until the Phase 13 deferred kernel fixes land, ran green on `main` after their landing of 2026-12-08: 8/8 builds, clippy IDENTICAL ×4, host 1841/0/4, aarch64 125/148, boot-tests ×2, quick KVM 186 s / TCG 190 s, std 340 stages KVM 199 s / TCG 249 s, 16/16 flake gates): `28197eb` `xtask` `r9-replaced:` support in `compare_members` + `examples/factotum` crypto/wire codecs (`des`, `cap`, `wire`, `ndb`, oracle-pinned 140,920/0 against Harvey's C); `bf65365` `factotum` core state machine and `r9_9p::Handler` filesystem (oracle-pinned 22,094/0 against 23 verbatim Harvey C files + `harness.c` `fs.c` helpers, 512 golden rows in `tests/donor_proto.txt`); `84c0ce9` thin r9 shell (`main.rs`, 1 `unsafe` `fork` block), `examples/factotumtest` (12 checks), and std gate leg 4l (340 stages KVM/TCG); `286887b` manifest swap replacing `/amd64/bin/hfactotum` in `amd64/{cpu,auth,services,tier}.toml`.  Verified from a clean worktree (`wt-land-1301`): host suite 1824/0 (`test-user`: `factotum` 19 tests in 0.01 s), clippy IDENTICAL ×4, `--compare-reference` 4/4, `cargo xtask gate` KVM (210 s) & TCG (218 s) (`drawterm` -> `cpu -R` -> Rust `factotum` -> `rio` + `-G`), `auth` (60 s), `services` (27 s), `tier1` (12 s), `smoke` (78 s), `std` KVM (162 s) & TCG (262 s) (340 stages), and 13 mutations caught (`06-01-RED.log`).  `06-01-SUMMARY.md`.*
- [x] 06-02-PLAN.md — Enable `#¤` (`dev_cap`) in `aarch64/lib/config_virtshell.toml`, wire 12-check `factotumtest` into `boot-r9-std-a64`, and tick `USER-05`
  *Executed 2026-12-10 on the owner's `aarch64-darwin` host (`7e2b4b1e` plans, `5f3b6c4c` RED, `d8a62691` the `dev` key, `bb790942` the gate leg, `b126e144` the manifests, `2108e326` the app wrappers' shellcheck): RED pinned `factotumtest: FAIL p9any-p9sk1-tcp-authsrv: unexpected cap: ""` on the unchanged virtshell profile (`06-02-RED.log`); with `"cap"` in the standard boot's `dev` list, `#¤/caphash` → `#¤/capuse` mints `glenda@norbert@…` and `/arm64/bin/factotumtest` passes all 12 checks inside `boot-r9-std-a64` under HVF twice consecutively and TCG once (`factotumtest: PASS 12 checks`; the hosts' `timetest` venue note and the `taskpolicy` QEMU latency tier are in the summary).  Both `/arm64/bin/auth/factotum` and `/arm64/bin/hfactotum` become the Rust ELF64 in `bootfs`, `swap` and the generated `suite` image (`--compare-reference`: 151 members, three `r9-replaced:`).  Green regressions: `boot-r9-smoke`, `tier1`, `net-smoke`, `swap`, `sd`, `std-suite-a64` (29/29 pinned); host suite 1,855/0/4; `cargo xtask check` and aarch64-virtshell clippy rc=0.  No kernel `.rs` byte or `port/src` line changed.  `USER-05` ticked (both architectures).  `06-02-SUMMARY.md`.*

**Wave 1 — Wire, Crypto/Auth & Network (`DIST-13`, `DIST-14`, `DIST-15`, `DIST-07`) + Owner Stop 1**
- [x] 06-03-PLAN.md — Multi-lane `9P2000.aead` wire, 2-stage Header/Payload MAC, 36B `StatelessCap`, `AFID_REKEY = 0xFFFF_FFFD` / `FID_CURRENT = 0xFFFF_FFFE`, callback tags, mandatory/advisory `ExtMask`, relative `EXT_DEADLINE` (`DIST-13`)
  *Executed 2026-12-10 (`4019c94f` the RED, `ec3adf8a` the crypto lane schedule, `9ea530c4` the envelope/cap/TLVs, `b0fb28e3` the three-lane session; `06-03-RED.log`, `06-03-SUMMARY.md`): `crypto/src/lane.rs` derives Control/Metadata/BulkPage keys from the RFC's 19-byte info and adds the 64-packet `ReplayWindow`; the envelope is `[header 28][TLVs][Header MAC 16][ciphertext][Payload MAC 32]` with a 44-byte structural minimum, `FrameFlags`, tag 0 invalid and NOTAG confined to version/re-key space; `MeshRouteHeader` is a 40-byte codec; the mandatory `0x00FF` zone fails closed while the advisory `0xFF00` zone skips unknown records, and `EXT_DEADLINE` is a relative nanosecond budget with a zero-expired rule; `StatelessCap` is 36 bytes (`authority_id_le`, 128-bit `"r9 stateless cap"` tag); `AFID_REKEY` is `0xFFFF_FFFD` and the `Session` seals/opens per lane (Control reliable, Metadata/BulkPage windowed under `datagram_mesh`), with `verify_header_stage` and `decrypt_single_dma_page` as the §15.C hooks.  `cargo xtask test-9p` 14 legs / 316 executions twice, host suite 1,894/0/4 twice, `check`/`clippy` twice, `boot-r9-smp-stress` twice, x86_64 kernel build + both clippy legs rc=0; the q35 quick gate is Linux-host only (`GATE-VENUE not-linux`).*

- [x] 06-04-PLAN.md — `crypto/src/{noise_ik,cert}.rs`: pinned X25519 + Ed25519, `Noise_IKpsk2`, 152B `MeshCert`, 144B `SignedCrlHeader` + `revoked.roar`, 48B `CapGrant` (`DIST-14` Part A)
  *Executed 2026-12-10 (`ab056601` the RED, `fd662ec6` the crypto modules, `0a0896bd` the test-9p/xtask wiring; `06-04-RED.log`, `06-04-SUMMARY.md`): `crypto/src/cert.rs`-shaped 152B `MeshCert` (88B TBS + 64B Ed25519), 144B `SignedCrlHeader` (`R9CR`, monotonic `crl_seq`, BLAKE3 body digest, `CrlChecker`), delegated `AUTHORITY` verification; `crypto/src/noise_ik.rs` 296B Msg1 / 112B Msg2, 168B `ClientAuthPayload`, 48B `CapGrant`, the four-mix Noise chain and `S_session`.  Pinned `x25519-dalek 2.0.1` + `ed25519-dalek 2.1.1` + `curve25519-dalek 4.1.2`, serial backend forced for the kernel targets; `UNSAFE-AUDIT.md` updated.  `test-9p` 22 legs / 336 tests twice, host 1,934/0/4 twice, check/clippy twice, both kernel builds and their clippy legs rc=0, `boot-r9-smoke` green.  `DIST-14` stays open for Part B (06-05).*

- [x] 06-05-PLAN.md — Rust `factotum` `proto=noise_ik` + `MeshCert`/CRL hot-reload and `examples/domctl` CLI (`#![forbid(unsafe_code)]`, `libstd_r9`) (`DIST-14` Part B)
  *Executed 2026-12-10 (`4b7e784a` the RED, `4ed3cd54` factotum, `a078dbe7` domctl, `b6f4bf59` test-user/manifests; `06-05-RED.log`, `06-05-SUMMARY.md`): factotum gains `mesh_ca`/`mesh_id`/`mesh_peer`/`mesh_crl` ctl keys (all `!` fields masked), the client/server `noise_ik` RPC (296B/112B, 85-byte `done`), cert/CRL verification and `Env::read_file` hot reload; `domctl` implements `init-ca`/`gen-node`/`issue-cert`/`pack-crl`/`inspect` with atomic writes and end-to-end tests; both are staged in the amd64 chain and arm64 bootfs/suite manifests.  `test-user` factotum 22 + domctl 2 twice, `test-9p` 22 legs / 336 tests twice, host 1,947/0/4 twice, check/clippy twice, four std builds rc=0, `boot-r9-std-a64` HVF ×2 + TCG ×1 with `factotumtest` 12/12.  `DIST-14` ticked.*

- [x] 06-06-PLAN.md — Real `#M` server (`port/src/exportfs.rs`), TCP/mesh-capable `devmnt` (`Rversion` `epoch[2]`, `H_0`, in-band re-key, callback demux, `Session::poll` tick hook), and kernel 9P listener (`DIST-15` Part A)
  *Executed 2026-12-10 (`e36e6ef7` the RED, `62471636` the port modules, `2162d3db` the test-9p leg; `06-06-RED.log`, `06-06-SUMMARY.md`): `exportfs` (`ServerBootstrapDriver` with `msize/version/epoch[2]`, full-frame `H_0`, `FactotumRpcChan` Noise completion, `DialectDecision`, `ExportSession` over `ExportVfs`, O(1) `verify_active_cap_entry`, `ConnectionListener`/`serve_connection`) and `devmnt`'s `ClientBootstrapDriver`, `DEV_IP` fversion, `0x8000..=0xFFFE` callback queue and `poll_sessions` on both arch ticks.  `test-9p` 24 legs / 346 tests twice, host 1,957/0/4 twice, check/clippy twice, both kernel builds rc=0, smoke and the aarch64 std gate green.  The TCP/mesh `devmnt` legs and the real `#M` TCP listener adapter are 06-08's half.*
- [x] 06-07-PLAN.md — Legacy bounce gateway (`port/src/legacy_9p.rs` + `CLFLUSHOPT`/`DC CIVAC`), `rfork(RFNOLEGACY)` (`bit 18`) + `Chan::untrusted_wire`, `plan9port` hostfwd interop gate, and `docs/threat-model.md` update (`DIST-07`)
  *Executed 2026-12-10 (`e852aa01` the RED, `57ccfff3` the gateway/containment, `ee56df00` the threat model and gate; `06-07-RED.log`, `06-07-SUMMARY.md`): `legacy_9p` serves the four cleartext dialects through two pre-allocated bounce frames, zeroized and cache-cleaned (`CLFLUSHOPT`/`CLFLUSH`+`MFENCE`, `DC CIVAC`+`DSB ISH`) per release; `Chan::untrusted_wire` survives dup/clone and is refused at walk/open/bind/mount/inherit under bit 18; `factotum` takes `RFNOLEGACY` beside `private`/`noswap`; N10 is recorded with the two legacy rows now Phase 6-status.  Host 1,962/0/4 twice, `test-9p` 346 twice, check/clippy twice, both kernel builds rc=0, smoke and `boot-r9-std-a64` (12/12) green; the x86_64 `boot-r9-legacy-9p-x64` gate is committed for the Linux/CI venue and unrun here.  `DIST-07` ticked.*
- [ ] 06-08-PLAN.md — Unprivileged two-VM `-netdev socket,udp=…` harness (`x86_64` & `aarch64`), `aead_exportfs_two_vm_virtionet_mount_and_exec`, and **Phase 6 Owner Stop 1** (`DIST-15` Part B)
  *Option 1 authorized and implemented 2026-12-11 (`8cf7f79c`, `9c8069fe`, `1f182ce5`, `e6e75d12`; `06-08-RED.log`, `06-08-SUMMARY.md`, `06-OWNER-STOP-1.md`): `port/src/mesh.rs` (`#m` export/mount), the shared sealed client, the fid-aware `ExportVfs::walk`, the D-05 epoch tail and the devip pre-established read fix.  The live TWRITE fault was the ~2 KiB BLAKE3 transcript overrunning the deep serve stack; boxing `ServerBootstrapDriver` fixed it.  The slirp two-guest gate mounts and executes the remote ELF64 on aarch64 (HVF ×2, TCG ×2); the x86_64 gate and both TCG CI jobs are committed for the Linux venue.  `DIST-15` Part B's certified `Noise_IKpsk2`/`MeshCert`/CRL leg remains open; the option-1 commits are local, not pushed.  The cumulative Wave 1 `port/src` diff is `06-WAVE-1-PORT-DIFF.patch` (17 files, +2,576/−335).*

**Wave 2 — Distributed Semantics, Union Mounts & `#M` Ring (`DIST-01`..`DIST-06`, `DIST-08`, `DIST-12`) + Owner Stop 2**
- [x] 06-09-PLAN.md — Prefix-atomic `Tcompound`, bidirectional 20B-param `Tstream`/`Rstream` + O(1) 3-lane scheduler, and `Treclaim`/`Rreclaim` (`DIST-01`, `DIST-02`, `DIST-05`)
  *Executed 2026-12-11 (`69bd81b3` the handlers, `d392108a` the first summary, plus the integration commit; `06-09-RED.log`, `06-09-SUMMARY.md`): `Tcompound` interprets full 9P frames on Metadata with `FID_CURRENT` and prefix atomicity; `StreamEngine` gives both servers one open/data/credit/fin machine, the `devmnt` client sender enforces `EXT_STREAM_PRIO`, replenishes on an empty credit frame and resumes at the committed 4 KiB offset, and `Mnt`'s tag path drains Control > Metadata > BulkPage through the O(1) `LaneScheduler`; `FidTable::reclaim` restores token-verified old-epoch handles into `reclaimed_fids`, and `fid::poll_reclaims` sweeps the rest from `poll_sessions` at the 30 s deadline.  Host 1,997/0/4 twice, `test-9p` 26 legs / 366 tests twice, check/clippy and both kernel builds rc=0; fixed aarch64 mesh gate, QEMU L2 `stream` and 3-host `vde` gates all pass.  `DIST-01`, `DIST-02` and `DIST-05` ticked.*
- [x] 06-10-PLAN.md — Geometric chunk spine (`framestore`), 64B `LeaseRecord` + `ClientSet` + per-client fenced `Tlease_revoke`, and client `EXT_QID_VOLATILITY` caching (`DIST-03`, `DIST-04`)
  *Executed 2026-12-11 (`41721185` spine/table/cache/exporter, `3f5c03ba` live lease/read deadline, `3f3f9b0b` timed devip read, plus the volatile/2 MiB/star commit; `06-10-RED.log`, `06-10-SUMMARY.md`):* the four/eight-word geometric spine, the 64-byte `LeaseRecord`/`LeaseTable` (inline-4 `ClientSet`, Roaring spill), the `LeaseHub`/`SessionControl` live two-session revoke over sealed Control (writer blocks, acks grant, timeout fences only the silent id), the client `LeaseCache`/`Volatility` path (immutable zero-`Tread` reads, leased revoke flush, volatile uncached + unpadded `PAGE_ALIGNED == 0`, 2 MiB promotion), `EXT_QID_VOLATILITY` on export replies, the eight-worker concurrent `#m` exporter with `ChanGuard`, `NCONV=64`, timed devip reads + keepalive, and the two-client star gate are green.  `DIST-03` and `DIST-04` ticked.  Host 2,038/0/4, `test-9p` 28 legs / 388 tests, check/clippy and both kernel builds rc=0; fixed, stream, three-vm-vde chain and three-vm-vde-star gates pass.
- [x] 06-11-PLAN.md — Parallel union mounts (`port/src/union.rs`, `MNT_MESH_SOFT`), `#M` `healthy_replicas` Roaring bitmap, `#M` ring bypass (`/dev/mnt/<conn>/ring` + `segattach`), 2-CPU semantics stress gate, and **Phase 6 Owner Stop 2** (`DIST-06`, `DIST-08`, `DIST-12`)
  *Executed 2026-12-12 (`06-11-RED.log`, `06-11-RING-DESIGN.md`, `06-11-SUMMARY.md`, `06-OWNER-STOP-2.md`; `ae9fe390` closes the per-probe soft deadline):* the union coordinator is wired into `namec` through the arch `FrameStore` factory; `Mnt` rebind finishes a fresh Noise session, replays every active `Treclaim`, and resumes `Tstream` at the committed 4 KiB cursor; `#m/<conn>/ring` maps a file-backed segment and the `ring-serve` kproc consumes its SQ/CQ through the arch word hooks; `semantics_smp2` and the `-smp 2` `boot-r9-smp-stress` gate (healthy replicas + ring) pass twice.  Host 2,379/0/4 twice, `test-9p` 32 legs / 422 tests twice, check/clippy and both kernel builds rc=0; fixed and stream gates pass.  **Owner Stop 2 cleared 2026-12-12; `DIST-06`, `DIST-08`, `DIST-12` ticked.**

**Wave 3 — Signed Mesh Service Discovery (`DIST-09`..`DIST-11`) + Owner Stop 3**
- [x] 06-12-PLAN.md — Kernel multicast receive (`netif`/`devether`/`devip` v4+v6), link-change/roaming hygiene, `meshscale=` boot token (D-13), and `factotum` `MeshBeaconV1` Ed25519 sign/verify RPC (`DIST-09` prereq)
  *Executed 2026-12-12 (`06-12-RED.log`, `06-12-SUMMARY.md`):* the software multicast MAC filter + UDP group join, `VIRTIO_ISR_CONFIG` link state/`linkgen`, the idle `devip-poll` kproc, ARP/TCP address-removal hygiene, `fe80::/64`/SLAAC, normalized `meshscale=` on both arches, and factotum's `mesh_beacon_sign`/`verify` with the CRL/cert path.  `cargo xtask test` 2,533/0 (fresh worktree), `test-9p` 32/422, `test-user` 19, both kernel builds rc=0, `boot-r9-net-smoke` twice PASS.
- [x] 06-13-PLAN.md — `examples/beacon` & `examples/discover` (`#![forbid(unsafe_code)]`, `libstd_r9`), 208B signed `MeshBeaconV1`, overlay relay, `/srv/{node_hex}_…` + `/n/dom/…`, 30 s / 330 s multi-path lifecycle gate, and **Phase 6 Owner Stop 3** (`DIST-09`, `DIST-10`, `DIST-11`)
  *Executed 2026-12-13 (`06-13-RED.log`, `06-13-SUMMARY.md`, `06-OWNER-STOP-3.md`; `7f8bbb15`, `fa944a80`, `f8961b84`):* both `#![forbid(unsafe_code)]` daemons and their pure cores pass all eight matrix invariants (208B wire + every one-bit flip, relay flood/hop/duplicate cache, Noise/`MeshCert` ingress, group ACL, 30 s/330 s staged degrade, alternate recovery without re-key, Roaring CRL prune, roaming rebind with forged-endpoint refusal); `test-user` beacon 7/discover 11, check/clippy, host suite, `threat_model` 10/10, both arches, `boot-r9-smoke` and the certified 2-VM stream gate are green.  **Owner Stop 3 cleared 2026-12-13: host evidence accepted, `DIST-09`, `DIST-10`, `DIST-11` ticked, and the live two-VM discovery mount leg recorded as an open harness defect (non-gating CI).**

**Wave 4 — `BulkPage` Zero-Copy Sealed-Frame Demand Pager (Last, per `09-CONTEXT.md` D-21) + Final Owner Stop 4**
- [x] 06-14-PLAN.md — `ds/src/aead_pager.rs` (`#![forbid(unsafe_code)]`), `port/src/pager_bridge.rs`, `{x86_64,aarch64}/src/aead_fault.rs`, §15.C pins 6–8, and **Phase 6 Closing Records & Owner Stop 4** (`DIST-16`)
**Open questions**: *Original 2026-11-29 notes settled by `06-CONTEXT.md` D-01..D-15 and Phase 9 (`STD-K02`..`STD-K06`), then realigned 2026-12-10 with the December 2026 RFC (`.planning/rfc-9p2000-aead.md`, commit `d5ebd728`) and `docs/` mesh specifications (`factotum-mesh-bringup.md`, `meshcerts_roaringbitmap_crl_integration.md`, `domctl_domain_authority_cli_libstd_r9.md`, `r9-mesh-service-discovery.md`, `r9-mesh-permissions-and-test-plan.md`):*
- **Settled 2026-11-29 (`06-CONTEXT.md` D-01..D-15) & Phase 9:** three waves with an owner stop after each (network first, then semantics, then discovery; D-01); `segattach`/`segdetach`/`segfree` (`STD-K03`), x86_64 wall clock + `#c/bintime` (`STD-K02`), IPv6 TCP/UDP (`STD-K04`), and native static ELF64 (`STD-K06`) are already landed on `main`; `port/src` diff-first rule waived per wave with cumulative review at each owner stop (D-15); geometric chunk spine taken for leases/union routes (D-14).
- **Aligned 2026-12-10 (December 2026 RFC & `docs/` specs):**
  - *Wire & crypto (DIST-13, DIST-14):* Phase 4 wire evolves to 2-stage Header MAC (16B) + Payload MAC (32B), `FrameFlags`, optional 40B `MeshRouteHeader`, 3 `MeshLane`s (19B HKDF info, 64-packet datagram replay window), 36B `StatelessCap` (`authority_id` + 128-bit tag), `AFID_REKEY = 0xFFFF_FFFD` / `FID_CURRENT = 0xFFFF_FFFE` (settling D-06), mandatory/advisory `ExtMask`, relative `EXT_DEADLINE`, and `Noise_IKpsk2` + 152B Ed25519 `MeshCert` + 144B `SignedCrlHeader`/`revoked.roar` + `sys/src/cmd/domctl` (built on `libstd_r9`). Per the owner's 2026-12-06 direction (`09-CONTEXT.md` D-21), `noise_ik` is its own plan after `06-01`, and the `BulkPage` sealed-frame pager (`DIST-16`) comes last after live sessions exist.
  - *Discovery (DIST-09..DIST-11):* `DiscoveryBeaconV2` (`R9DSC2`, hostname-keyed) is superseded by Ed25519-signed 208B `MeshBeaconV1` (`R9MSH1`, `NodeId`-keyed `/srv/{node_hex}_{res_class}_{res_instance}` + `/n/dom/{domain}/services/...`), settling W7 and closing threat-model beacon spoofing. `cmd/beacon`, `cmd/discover`, and `cmd/domctl` are all native ELF64 `#![forbid(unsafe_code)]` `libstd_r9` binaries (aligned in `docs/r9-mesh-service-discovery.md` §§7–8).
  - *Scope & reconciliation note:* Software RAM encryption, PKEYs/`WRPKRU`, and shadow frames remain permanently retired (v3.0 compendium §1); `DIST-16` (`ds/src/aead_pager.rs` `#![forbid(unsafe_code)]` + `{x86_64,aarch64}/src/aead_fault.rs`) applies strictly to wire-ciphertext `BulkPage` DMA frames per RFC §9 and the owner's 2026-12-06 decision (`09-CONTEXT.md` D-21). `docs/r9-mesh-permissions-and-test-plan.md` Test Suite 4 has been aligned: Test 4.1 (`TEST_MMU_RFNOLEGACY`) tests hardware MMU isolation + `rfork(RFNOLEGACY)` (`bit 18`) enforcement (`DIST-07`), and Test 4.2 (`TEST_BULKPAGE_PAGER`) maps to `DIST-16`.
  - *Remaining open items before Wave 1:* none from Wave 0 — the aarch64 `factotum` `p9any-p9sk1-tcp-authsrv` empty-cap check was closed by plan `06-02` on 2026-12-10 (`#¤` in virtshell, 12/12 checks; `USER-05` ticked). (`docs/factotum-mesh-bringup.md` §§10–11 now emits `Rversion` `msize[4] version[] epoch[2]` with absent-field defaulting to epoch `0` and full-frame absorption into `H_0`, matching D-05.)

#### Phase 7: Guide Phase 5 - Process Lifecycle, Stack-Safe Notes and riscv64 Sync
**Goal**: Notes are delivered only onto a genuine stack, and the riscv64 kernel is back in step with the portable layer.
**Depends on**: Phase 6
**Requirements**: PROC-04, RV-01, RV-02
**Success Criteria** (what must be TRUE):
  1. A note aimed at a frame that is not on a stack is refused, and stack-spoofing probes trap while frames stay within stack bounds.
  2. The riscv64 kernel uses `port::rfork` and implements the SMP traits the other two architectures implement, with no architecture-specific assumption leaking into `port/`.
  3. The riscv64 kernel builds and passes a boot smoke on QEMU.
**Plans**: Part A (`PROC-04`) executed 2026-12-12 on `phase-07/stack-safe-notes`: `9503682a` (kernel validation on both architectures, host pins) and `a78a23dc` (in-guest `synctest` spoof probe, 13 checks); `07-PROC-04-SUMMARY.md`. RV-01 (`bf19de21`) and RV-02 (`3a6c99ac`) are already on `main`.
**Open questions**: `RFNOLEGACY` enforcement is DIST-07 in Phase 6; the v3.0 guide lists it under both phases, and it is not repeated here. The `rfork` crypto flags and sibling key isolation (old PROC-01, PROC-02, PROC-03, PROC-05 and PT Suite 4) are retired with software cryptographic memory. Which riscv64 machine and gate the smoke uses, and whether riscv64 joins the deny lint and `UNSAFE-AUDIT.md` here, are planning decisions. Landing site `kern/src/notes.rs` does not exist at HEAD. Edits under `port/src` need owner approval.

### v3.2 SMP Scale-Out and Native std (Planned)

**Milestone Goal:** The kernel scales past two CPUs with the deferred verification closed, and Rust programs written with ordinary `std` run on r9.

- [ ] **Phase 8: SMP Scale-Out and Deferred Verification** - more than two CPUs under soak, the full arm64 HVF series, WINDOWS items closed, `#c/sysstat`'s load, idle and interrupt numbers (SMP-14)
- [x] **Phase 9: Milestone STD - libstd_r9 Native Standard Library** *(20 of 20 plans complete 2026-12-10; `STD-01`..`STD-07` & `STD-K01`..`STD-K06` all ticked; `09-OWNER-STOP.md`)* - `std` fs, net, thread, sync, process, alloc, time, env, `std::os::fd`, `std::os::r9`, and native ELF64 over Plan 9 syscalls on both `x86_64` and `aarch64`
- [x] **Phase 17: Memory Reclaim — Eviction, Swap and Large Pages** *(3 of 3 plans executed 2026-12-03 and pushed — 17-03 at `8383fc6`; its follow-ups and the performance reading pushed at the owner's word, `origin/main` = `dabb942`; and A7 with the post-exit reading and the gate program's steadings, then the fork's arms look, pin and look again over a mark the sweep left, a gate reading made again and `port::smp`'s test, pushed 2026-12-04 at the owner's words, `origin/main` = `a137ec8`, CI green on both workflows; `.planning/phases/17-memory-reclaim-eviction-swap-large-pages/17-03-SUMMARY.md`)* - the clock sweep in the page cache, anonymous swap to compressed RAM through a kernel pager under a zero-IPI epoch, `#c/swap`, and 2 MiB blocks for dense shared segments

#### Phase 8: SMP Scale-Out and Deferred Verification
**Goal**: r9 runs on more than two CPUs without deadlock or fault, and the verification the owner deferred to the SMP work is closed.
**Depends on**: Phase 5, Phase 7
**Requirements**: SMP-05, SMP-06, SMP-10, SMP-14
**Success Criteria** (what must be TRUE):
  1. r9 boots on QEMU q35 x86_64 with more than two CPUs, all online and scheduling, reaches rio repeatedly, and an 8-way soak shows no deadlock and no triple fault.
  2. The full arm64 HVF series passes (smoke 1753, net-smoke 36, tier-1 10, cpu 36, plus 3 TCG each).
  3. WINDOWS #70 and #66 are fixed and #49 is closed, with the open-entry ledger kept in a live file.
  4. `#c/sysstat` accounts the load, the idle time and the interrupt time on every processor, the cost of the accounting measured against `perfbench` and read before it lands (SMP-14).
**Plans**: TBD
**Open questions**: Two-CPU bring-up, per-CPU state and the lock audit moved to Phase 5 on 2026-11-25; this phase keeps what needs more CPUs or long venue time. The WINDOWS ledger is frozen under `.planning/legacy/WINDOWS.md` (51 open, 4 waived, 17 fixed, 72 total); re-home open entries to a live file before updating. The ~4.4 hour full HVF series is owner-run venue time. Edits under `port/src` need owner approval. `#c/sysstat`'s load, idle and interrupt numbers were deferred here by the owner on 2026-12-04 (SMP-14): the file took Plan 9's shape that day with the three standing at 0, and they land with this phase, no later than the soak's reading, their cost measured first.

#### Phase 9: Milestone STD - libstd_r9 Native Standard Library
**Goal**: A Rust program using ordinary `std` builds for r9, runs as a static ELF64 without `#![no_std]` (until 2026-12-06 an `a.out`: the owner's reversal, `09-CONTEXT.md` D-21), and uses files, networking, threads, processes, time and environment through Plan 9 primitives.
**Depends on**: Phase 5.  It runs before Phase 6 (owner, 2026-11-29): factotum, pulled forward from Phase 12, is the std's first consumer and Phase 6's first work
**Requirements**: STD-01, STD-02, STD-03, STD-04, STD-05, STD-06, STD-07, STD-K01, STD-K02, STD-K03, STD-K04, STD-K05, STD-K06
**Success Criteria** (what must be TRUE):
  1. A Rust binary written with `std` builds for an r9 userland target, is linked as the ELF64 itself and loaded by the kernel's own reader (until 2026-12-06 it was converted to `a.out` by `xtask/src/elf2aout.rs`; D-21), and runs on r9 under q35.
  2. `std::fs` opens, reads, writes, stats, lists and removes files over 9P, and `std::net` connects and accepts over `/net/tcp` using both IPv4 and IPv6 dial strings.
  3. `std::thread` spawns and joins threads across CPUs, and `Mutex` contention sleeps and wakes through `rendezvous`.
  4. The `std` test suite passes on r9 under multi-CPU, with `std::process`, `env`, `time` and `alloc` covered.
  5. The prerequisites hold: a boot forks more processes than the table holds without "proc: table full"; `nsec()` answers on x86_64 and `#c/bintime` serves; `segattach`, `segdetach` and `segfree` answer with the donor's semantics; TCP and UDP over IPv6 connect (STD-K01 to STD-K05; the owner's decisions of 2026-11-29); a static ELF64's loads hold their bytes and their permissions, and each image r9 does not run is refused by name (STD-K06; the owner's reversal of 2026-12-06).
**Plans:** 20/20 plans executed (Complete 2026-12-10: `09-01`..`09-05`, `09-05b`, `09-06`..`09-19`; `09-14` aarch64 std + gates + suite green under HVF and TCG, landed and pushed `6b08a144`; `09-15` closing records, `UNSAFE-AUDIT.md` reconciliation, `HowItWorks.md`/`README.md`/`RESULTS.md` sync, and `09-OWNER-STOP.md`; `STD-01`..`STD-07` and `STD-K01`..`STD-K06` all ticked)

Plans:
**Wave 1 — the committed shape**
- [x] 09-01-PLAN.md — The r9 std overlay in the tree, the target, `elf2aout`, `cargo xtask std`, the program in the chain image, and the gate (`STD-01`, `STD-K05`)
  *Executed (2026-11-29): `sys/src/libstd_r9/` (the overlay, the x86_64 target, the link layout, the example `rhello`), `xtask/src/{elf2aout,std_overlay,std_build}.rs` and `cargo xtask std`, the chain image's first r9-built member with the assembler building it, and the gate `boot-r9-std-x64` — RED once (a std that cannot print), then GREEN three times under KVM, twice under TCG, once on two cores.  The overlay's unsafe policy is carried by the files' own attributes (UNSAFE-AUDIT's userland delta).  Two kernel findings recorded for the phase: the console path mis-delivers `=` typed at the prompt, and a program's console read returns 0 bytes at once (`09-01-SUMMARY.md`).*
  *Both closed 2026-12-01 at the owner's word: the first was rc's own grammar — in Plan 9's rc `=` ends a word, so `echo ab=cd` unquoted is a syntax error of the shell's, and the console delivers every character intact; the second was the overlay's zero-byte buffer for the standard input, which made every `BufRead` method see end of file at once — fixed to upstream's 8 KiB, with `rhello`'s `read` and `readline` modes and the std gate's `stdin` leg (forty-six stages; RED kept in `09-01-CONSOLE-RED.log`, GREEN twice under KVM and once under TCG).*

**Wave 2 — the kernel prerequisites**
- [x] 09-02-PLAN.md — The exit sweep on x86_64: process-table slots are reused (`STD-K01`)
  *Executed (2026-11-30): the audit first, and it made two fixes prerequisites, each its own commit — a child's parent is named by table slot and pid, and a brk arm cannot outlive an RFMEM member's exit — plus a returned kernel-stack slot comes back zeroed.  Then the sweep as the last step of the deferred reap, and the std gate's leg that forks 2,176 times at the 2,048-slot table the chain image's kernel carries (the plan said 512; see the summary): RED once, then GREEN four times under KVM and twice under TCG; the churn, smp-stress, smoke, tier-1, services, net-smoke, auth and mem-pressure x64 gates at their usual stage counts; the kernel's per-exit heap residue of 128 bytes is gone.  The sweep's assertion over the page cache's reverse map landed the same day with the owner's approval of its one `port/src` query (`5517368`).  STD-K01 stays open for aarch64 (plan 09-03; `09-02-SUMMARY.md`).*
- [x] 09-03-PLAN.md — The exit sweep on aarch64 (`STD-K01`)
  *Executed (2026-11-30): the audit found x86_64's two hazards present verbatim (the raw parent pointer, the brk arm's member pointers — fixed first, `cfa8aee` and `6aefd60`) and a third of aarch64's own: each process's kernel stack was bumped into fresh kernel addresses and never unmapped, so a reused slot would have left dead stacks' frames mapped and grown the kernel table for the machine's life.  A stack's addresses are its table slot's now (`aarch64/src/kstack.rs`, `8125326`), and the sweep is the deferred reap's last step with the log and the reverse map asserted empty (`e3a4b2e`).  RED once (the 512th process exits and rc's next fork fails with "proc: table full"), then GREEN twice under TCG with the five other aarch64 gates at their usual stage counts.  STD-K01 is complete on both architectures; the aarch64 HVF pass is the owner's, on the Mac (`09-03-SUMMARY.md`).*
- [x] 09-04-PLAN.md — The wall clock on x86_64 and `#c/bintime` (`STD-K02`)
  *Executed (2026-11-30): the x86_64 clock (`9eca3b6` — the RTC read once at boot and anchored to the TSC, `nsec()` answering, `tos->cyclefreq` carrying the measured TSC rate) and `#c/bintime` on both architectures (`2e9b314` — the `port/src` diff shown first and approved, 24 bytes through a clock hook each architecture registers, a boot self-test reading the file twice through its own path).  The owner's decision on the draft: the numbers are in the processor's NATIVE byte order, verified little-endian on both (the context's D-11); the donor's writes to the file are a feature to build soon (D-12).  RED once, then GREEN on both architectures — the std gate twice under KVM and once under TCG with the bintime stage, the aarch64 smoke gate twice under TCG.  The std program reads the file in plan 09-10 (`09-04-SUMMARY.md`).*
- [x] 09-05-PLAN.md — `segattach`, `segdetach` and `segfree` join the table (`STD-K03`)
  *Executed (2026-11-30): five commits over `877e772`, pushed the same day at the owner's word, the tip's CI green end to end — `9af4f47` x86_64's kernel side (`attach.rs`, two log kinds so a record names its own leaf, the fault's named guard kill, fork's share-or-copy, exec's division with the pages kept, the three handlers, `brk`'s refusal); `fcb52eb` a width fix the first commit needed (`len` is a `ulong`, 32-bit on the wire); `b263d7c` aarch64's kernel side; `9c8411e` a shared segment shared whole at the fork (the gate measured the first design's private page-ins); `270b887` the gate leg — `/bin/segtest`, the tree's first RAW program, ten stages in the std gate.  RED once on `877e772`'s kernel (`syscall 30 unimplemented`), GREEN under KVM twice and TCG once, 30 stages; every other x86_64 and aarch64 gate at its usual count.  Two corrections the execution forced, both the manual page's against the plan's text: `SG_RONLY` is the segment's (a guarded stack is two segments), and `attr`/`len` are 32-bit on the wire.  aarch64's gate leg waits for plan 09-14's userland target.  `quick-gate-tcg` was red once on `877e772` — unexplained: 4 of 4 here, and green on this tip; its log was never read.  The owner's answers of 2026-11-30 (the context's D-13 to D-16): aarch64's leg waits for plan 09-14; `attach.rs` is lifted into `port/src` (a diff shown first, the copies to go); plan 09-10 carries the `#c/bintime` writes; lazily shared segments get their own plan, next, before 09-06 — lock-free throughout, `segfree` freeing for every sharer, the RFMEM frame table for the count.  (`09-05-SUMMARY.md`.)*
- [x] 09-05b-PLAN.md — Lazily shared segments: one segment object and a page map, so a fork costs nothing whatever the segment's size (`STD-K03`, `STD-04`)
  *Executed (2026-12-01), committed on `main` and not pushed: `72977c6` the count's home (D-17, a `BTreeMap`); `1f1f1c3` the table's steps through a shared reference and `insert_in_place`, with a published table that never moves (`Retired`) — fixing a latent use-after-free in every step of the mapping log and the page cache; `cf86e42` `ProcLog::get_or_insert`; `9611cff` the handle; `e35cfe0` x86_64's and `48f803d` aarch64's kernel side, the fork sweep of `9c8411e` deleted; `706b16c` the leg `segshare` — a 2 GiB shared segment forked on a 1 GiB guest, RED kept (`09-05b-RED.log`), GREEN twice under KVM and once under TCG, forty stages.  Miri over the table module with all sixty-four seeds.  A `ds/src/tpht` diff found after the approved three landed at the owner's word (`4db70a8`: a move's first pass holds the block).  Summary in `09-05b-SUMMARY.md`.*
  *Written 2026-12-01, not executed — the owner's number of 2026-11-30 ("call the lazy plan 09-05b"); what it builds is the context's D-16: the page map on the mapping log's kind of frame-backed table, a first appearance lock-free (the table's steps and its insert through a shared reference), `segfree` freeing for every sharer, `SHARED_PAGES` for the count.  It replaces the eager fork sweep of `9c8411e`.  The owner's readings of 2026-12-01 are recorded (D-17 the count's home a `BTreeMap`, D-18 the lock-free reading); execution waits for the word.*
- [x] 09-06-PLAN.md — IPv6 for TCP and UDP in the stack (`STD-K04`)
  *Ordered after the plan for lazily shared segments — the owner's D-16 of 2026-11-30 (its own plan, next; lock-free throughout).*
  *Executed (2026-12-01), committed on `main` and not pushed: `25c4adc` the address bridge — three helpers, and every v4-only site of tcp and udp in both families — with the bracketed dial text and findlocalip's loopback family (a second defect the leg found: with 127.0.0.1 added before ::1 a v6 connect bound 127.0.0.1 and timed out); `df227e8` a connect that fails before any handshake leaves the conv Idle (the owner: "don't inherit the bug from the donor"); `ae1bb97` the leg, typed rc in both net gates over ::1 on the loopback — the venue the plan measured, no slirp prefix.  The boot gates skipped at the owner's word; the leg green once per arch on the plan's kernel; host legs green.  Summary in `09-06-SUMMARY.md`; the RED kept in `09-06-RED.log`.*

**Wave 3 — the std backends on x86_64** *(blocked on Wave 2)*
- [x] 09-07-PLAN.md — `std::fs`, `std::io` and paths over Plan 9 files (`STD-02`)
  *Executed (2026-12-04), committed on `main` and not pushed: `3ec83fc` the backend — `fs/r9.rs` over open, create, pread and pwrite, seek, stat, remove and fd2path (File, OpenOptions, Metadata from the stat(5) record, ReadDir, canonicalize by the file's identity), ten wrappers in the raw floor, getcwd and chdir, the error kinds read off the kernel's words, `IsTerminal` through a crate-private `Console` (no `std::os::fd` yet), the applier at twelve dispatch edits; `68df1f0` the leg — the example `fstest`, thirty-two checks over ramfs (a new Harvey member of the chain image, mounted on /tmp), eighteen stages in the std gate (sixty-four).  RED kept (`09-07-RED.log`: the backend `unsupported`), GREEN twice under KVM and once under TCG on the final sources; the smoke and swap gates green on the changed image; `cargo xtask test` 1,555/0/4.  Three kernel findings recorded, none fixed: a file server's error string does not reach the program (and every refused reply is a console line — 216 in the leg); `fd2path` loses the device of a name walked from a device root; `..` through a mount is the server's.  STD-02 carries a Progress note; its tick is the owner's.  A finding of its verification, repaired in `056bf9c`: the overlay's lint attributes were never enforced — cargo caps the lints of every crate `-Zbuild-std` rebuilds — so `cargo xtask std` now lifts the cap for the crate `std` through a rustc wrapper, the SAFETY-comment rule is a `cargo xtask test` check, and the floors are clean under the lifted cap (three integer-to-pointer casts among them).  Summary in `09-07-SUMMARY.md`.*
- [x] 09-08-PLAN.md — `std::thread` and thread-local storage over `rfork` and the Tos page (`STD-04`)
  *Executed (2026-12-04), committed on `main` and not pushed: `172c196` the backend — a thread is an `rfork(RFPROC|RFMEM|RFNOWAIT)` process with a stack of its own behind a read-only guard page; the join one atomic word and the kernel's rendezvous (no park until plan 09-09); thread-locals a 256-slot table per thread through the top eight bytes of the thread's own Tos page, its destructors at its exit; the backend's raw half in the `rt` floor and `Thread::new` defined there (`thread/r9.rs` re-exports it and forbids `unsafe` — five floors, none added); the kernel's two host tests (exec leaves the Tos page's top to userland; an RFMEM fork keeps the Tos page and a `memory` segment the child's own); the applier at fourteen dispatch edits; `37396b9` the leg — the example `thrtest`, fifteen checks, the last a detached thread descending past its guard, its death named by pid (twenty stages in the std gate: eighty-four).  RED kept (`09-08-RED.log`: the backend `unsupported`), GREEN under KVM and under TCG through the flake on the committed sources; the smoke gate green on the changed image; `cargo xtask test` 1,565/0/4; the leg alone nine times.  One kernel finding, observed by a scratch host test and not fixed: a family's `brk` maps over a sibling's attached segment.  `available_parallelism` answers an error — the kernel names no processor count (until 2026-12-04; the paragraph below).  STD-04 carries a Progress note (it names `std::sync`, plan 09-09); its tick is the owner's.  Beside it, `6613064`: 09-07's `fstest` had dropped the result of one assertion.  Summary in `09-08-SUMMARY.md`.*
  *The processor count (2026-12-04), beside the plans — the owner's decisions of that day, committed on `main` and not pushed: `bb3e85c` `#c/sysstat` is Plan 9's (cons(3)) on both architectures — one line per processor, ten numbers in fields twelve wide (Harvey's `NUMSIZE`), the file 0666 and a write resetting every processor's counts; the counts raised on each cpu at its interrupt, syscall, page fault, pick and TLB flush; r9's four named memory-counter lines (the evictor, `palloc.hash`, the pool, the 2 MiB blocks) the last lines of `#c/swap`, so that `wc -l <#c/sysstat` counts processors as the donor's `cpurc` does.  `b2aebff` `available_parallelism` answers the file's line count (read in pieces through the floors; a text of another shape the documented error), thrtest's parallelism check requires 2 at -smp 2 and its sixteenth check finds the counts restarted after a write; the std gate 86 stages.  GREEN — `cargo xtask test` 1,571 passed, 0 failed; the std gate under KVM and TCG, the swap gate, the smoke gate, mem-pressure x86_64, large-memory (8G), aarch64's mem-pressure and swap under TCG; and the kernel half alone from a clean worktree before it was committed — x86_64 272, aarch64 108 and 124, `cargo xtask test` 1,571 passed, the std gate (84 stages, thrtest's fifteen), swap, smoke.  Load, idle % and interrupt % stand at 0: SMP-14 (Phase 8) defines when — with that phase, no later than its soak, the cost measured against `perfbench` first.  TLB faults stand at 0 too and are no deferred item: neither architecture has the event.  STD-04's Progress note and row carry it.*
- [x] 09-09-PLAN.md — `std::sync` on `rendezvous` (`STD-04`)
  *Executed (2026-12-04), committed on `main` and not pushed: `7d742c7` the backend — `std::sync` is upstream's futex-shaped locks (five more dispatch arms; nineteen) over `pal/r9/futex.rs`: a waiter sleeps in the kernel's rendezvous on a tag only it uses, and a waker finds it in a queue keyed by the futex's address (`waiters.rs`, plain memory under one spin lock); the plan's tag per address with a sleeper count is not built, the kernel's rendezvous being symmetric — two waiters on one tag would wake each other.  A timed park is a `sleep(2)` its waker ends with a note (the handler in the raw floor: `notify`, `noted`); no clock is read (plan 09-10).  `bdbf8d2` the queue's host test — seven checks, red on the removal that dropped the waiters behind a woken one, the hang the first queue made in most guests and read out of a held guest; `a582153` the example's eleventh check, a timed wait a notify answers; `a76e58d` the leg — `/bin/synctest`, eleven checks, thirteen stages in the std gate (ninety-nine); `9bad0d1` the overlay's README, HowItWorks and UNSAFE-AUDIT (60 blocks, 25 unsafe fns, 5 impls; no floor added).  RED kept (`09-09-RED.log`: the locks are `std`'s `no_threads` ones), GREEN under KVM and under TCG on the committed sources; `cargo xtask test` 1,578 passed, 0 failed, 4 ignored; each commit alone from a clean worktree.  No kernel byte changed and no kernel finding asks for a fix.  STD-04's tick stays the owner's: the descriptor group's wording, and aarch64 at plan 09-14.  Summary in `09-09-SUMMARY.md`.*
- [x] 09-10-PLAN.md — `std::time` over the TSC and `#c/bintime` (`STD-06`)
  *Carries `#c/bintime`'s writes too (D-12; placed here by D-15, 2026-11-30).*
  *Its std half executed (2026-12-05), committed on `main` and pushed 2026-12-05 with its records `d8d22e2`: `efac712` the std's own five warnings of the pushed 09-09 (a `drop` of a copied syscall result, unnoticed in the gates' logs), `e486e00` the RED (`timetest`), `f162930` the backend — the twentieth dispatch edit: `Instant` is the TSC scaled by the rate the kernel publishes in the Tos (`tos->cyclefreq`, no syscall), `SystemTime` is `#c/bintime`'s first eight bytes (opened, read, closed: three syscalls) in the unix shape — `5f4e1f5` the leg (115 stages; the shortest of five 100 ms sleeps as each clock read it, judged by the gate; `synctest`'s twelfth check, a timed receive), `60a6cca` the docs.  The kernel half — the three writes — is built, proven and committed on its own branch, `plan-09-10-bintime-writes` (`1063cd7` the kernel: `port/src/tod.rs`, the time of day under a seqlock, the console device's writes, both architectures' clocks over it; `8dfdd66` the leg, 117 stages; `1aa6afc` the docs) and waits for the owner's word as a diff (`09-10-TOD-DIFF.patch`), nothing of it on `main`: the plan stays open and STD-06 unticked.  Four facts of the kernel measured and recorded — a sleep returns up to a tick early, the TSC-deadline tick is re-armed from the handler's entry and runs 1.3 % slow, the wall clock stands up to 1.3 s behind the host's (none fixed), and a host test of `#c/swap` raced (fixed at the owner's word, `5682158`).  `09-10-SUMMARY.md`.*
  *Its kernel half landed (2026-12-05) at the owner's word ("I approved the plan 09-10 kernel diff as well"): `60dce53` `port/src/tod.rs` and both architectures' clocks over it, the console device's three writes; `fb67103` the leg (timetest's `bintime-writes` and `bintime-refuses`, eleven checks); `0386e26` the docs — the branch `plan-09-10-bintime-writes`'s three commits cherry-picked over plan 09-11's halves and verified with them on one tree before the push (the std gate's 146 stages under KVM and TCG, `cargo xtask test` 1,598 passed, 0 failed, 4 ignored, x86_64's smoke and swap gates, aarch64's smoke gate).  STD-06 stays unticked for its allocator half, the heap's large buffers through `segattach`, never built (`09-10-SUMMARY.md`).*
- [x] 09-11-PLAN.md — `std::process`, `std::env`, pipes and stdio (`STD-05`)
  *Its std half executed (2026-12-05), committed on `main` and not pushed: `2218ff2` the RED (`proctest`), `c4f3834` the backend — four dispatch edits (twenty-four) over `process/r9.rs` with its `waitmsg.rs`, `pipe/r9.rs` and `env/r9.rs`: a child is a fork and an exec (`RFPROC|RFFDG|RFNAMEG|RFENVG|RFNOTEG|RFREND`; the parent builds everything, the child between the fork and the exec touches no lock and no heap; whether the exec took through a pipe whose write end the child holds close-on-exec, the donor libthread's `procexec` protocol), a waiter thread of each child's own awaits it and publishes the status (the kernel's `await(2)` answers only the process that forked), the status is the exit message (D-06), `Child::kill` is the note `kill` to `/proc/<pid>/note`, `std::env` is `/env`, `io::pipe()` is `pipe(2)` — `88ff58e` the leg (137 stages; the kill of a child that said it is asleep, 0 to 3 ms to the child's exit), `c4ccc9a` the docs; `09-11-SUMMARY.md`.  GREEN — the std gate under KVM and TCG, `cargo xtask test` 1,585 passed, 0 failed, 4 ignored, the backend alone and the tip each from a clean worktree.  Its kernel half — the exec's note reset moved before its close-on-exec sweep on both architectures, because a kill posted at once after a spawn was dropped with the old image's notes (23 of 40 measured; `09-11-KERNEL-RED.log` red in three boots of three) — is built and proven on the branch `plan-09-11-exec-note-reset` (`a277368` the kernel, `1e786c4` the leg with `kill-at-once` as the fourteenth check, `d99f628` the docs) and shown as a diff (`09-11-EXEC-NOTE-DIFF.patch`) for the owner's word: nothing of it is on `main`, and STD-05 is not ticked until it lands.  Two findings for the kernel beside it: a spawn costs the fork's eager copy (7.3 ms median at no ballast under KVM, 0.98 ms more a MiB the parent has touched), and the console prints `exec: releasing N attached segment(s)` at every exec of a std child.*
  *Its kernel half landed the same day at the owner's word ("I approve the kernel change"): `a277368` the exec's note reset before its close-on-exec sweep on both architectures, `1e786c4` the leg (`kill-at-once`: twenty kills posted at once, each the child's end), `d99f628` the docs — `main` replayed onto the branch, the three commits keeping their hashes.  The owner accepted two of the plan's decisions with a condition each, and each is a check since `388d7df`: a child born with descriptors 0, 1 and 2 alone spawns and awaits a child of its own; a status's message reaches a file (each stream sent to one by the spawner; the program run from rc with `> file`) — proctest's sixteen checks, the std gate's 146 stages.  STD-05 ticked (`09-11-SUMMARY.md`).*
- [x] 09-12-PLAN.md — `std::net` over `/net` conversations (`STD-03`)
  *Executed (2026-12-05) in three pieces and landed whole the same day at the owner's word ("Please land the kernel fix"), all of it on `main` and none of it pushed: `354033e` the RED (`nettest` — `bind` answered `operation not supported on this platform`), `b9da6f6` the kernel half, `1be878c` the backend — two dispatch edits (twenty-six) over `net/connection/r9.rs` and `net/hostname/r9.rs`: a socket is a conversation of the kernel's ip device, `/net` where the name space has it and the kernel's own device where it does not; a listener `announce` and `N/listen`, a connect `connect <ip>!<port>` answering when the handshake does, UDP in `headers` mode with the 52-byte header and `connect` the std's own, and what has no verb on the kernel refused as `Unsupported` with the reason — and `6e1e3fa` the leg (the std gate's 174 stages, 28 of them new, and the docs).  The kernel half is two defects nettest found, each observed in a held guest before it was touched: devip's blocking loops registered smoltcp's one-shot waker after their last look and lost a wake (the hunt image hung in 5 boots of 10 on the kernel before it), and x86_64's net sweep was handed the tick count against a deadline in milliseconds, ten times late; the loops register and look under the one lock, and three writes ask by doing the send under it (shown as a diff in `09-12-DEVIP-LOST-WAKE-DIFF.patch`; the hunts 24 of 24, 18 gates of 18, clippy's warning sets identical to the kernel's before it).  The landing was `main` replayed onto the kernel's branch — the kernel commit and the RED keep their hashes, the backend's and the leg's are new — and the landed tip ran the std gate's 174 stages under KVM twice and TCG once from a clean worktree (`09-12-SUMMARY.md`).  A std gap beside it, the owner's word now to close in the kernel: a scoped thread cannot share its spawner's stack — the fork copies it — where `std::thread::scope` lets the closure borrow it.*
  *The stress after it (2026-12-05, at the owner's word "if there is still a hang in the TCP-read site I would like it fixed"): a scratch program's six modes on the loopback venue found three defects the leg's fifteen checks do not reach, each read in a held guest and pinned red before its fix — a connect on a reused local port whose four-tuple a lingering socket still held (one in about 350, fifteen seconds), a wake that reached the last waiter alone of a conversation (two readers on one stream), and a connect whose peer had closed already, asleep to its 120 s deadline (two silent boots of twenty-five) — three commits on `plan-09-12-tcp-stress-fixes` (`194987d`, `12440e3`, `8ba6085`), one diff for the owner's word (`09-12-TCP-STRESS-FIXES-DIFF.patch`, `port/` alone); verified from a clean worktree (1,603 host tests, eighteen gates, the quick gate) and by a hold loop of forty boots of 20,000 connects with none silent.  Not on `main`.*

**Wave 4 — the suite, aarch64, the stop** *(blocked on Wave 3)*
- [x] 09-13-PLAN.md — The std test suite on r9, x86_64 (`STD-07`)
  *Executed (2026-12-09) on two branches over `main` at `f98b345` and landed on `main` 2026-12-10 at the owner's word ("get both branches merged into main and push", given 2026-12-09), each onto the tip, the landed tip verified again from a clean worktree; the hashes here are the branches' before the landing: `plan-09-13-kernel` — `aa61f89` `#p/<pid>/ctl` takes `waitstop`, and `6dd8fe4`, `67c0db9`, `2f0b551`, `2bb29ab` four defects the suite found on the one descriptor table a family's threads share (`pipe(2)`'s pair under one lock, `fstat`/`fwstat`/`seek` riding a reference, the last sharer's claim in one step, `await(2)` taking a note) — and `plan-09-13-std-suite` on it, `f2e8014` to `b5d6ba6`: a test target builds and runs, the join and the exit, the std's own suite (152 tests, 137 run), upstream's own twenty-eight programs over the overlay, the rendezvous channel's packet in the heap, the exit's release of the program's descriptors, and the gate `boot-r9-std-suite-x64` with its CI job (`09-13-SUMMARY.md`; `09-13-KERNEL-DIFF.patch`).*
- [x] 09-14-PLAN.md — aarch64: the std's second proof (`STD-01`, `STD-04`, `STD-07`)
  *Executed, landed on `main`, and pushed 2026-12-10 (`ac8d41bc` q35 1 ms tick fix; `bee11228`..`6b08a144` aarch64 `waitstop`, sleep wake loop, EL0 counter + `tos->cyclefreq`, Tos page moved to `USTACKTOP`, 2 MiB `pin_page` cover, aarch64 std floor in `raw.rs`/`rt.rs`/`key/r9.rs`, `bootfs` examples + Rust `factotum`, `arm64/suite.toml`, `boot-r9-std-a64` & `boot-r9-std-suite-a64` flake apps & TCG CI jobs): both gates green under HVF and TCG (29/29 suite binaries held, `stdsuite` 137/0/15, `run-time-detect` pinned 0); host suite 1,855/0. Open: aarch64 `factotumtest` `p9any-p9sk1-tcp-authsrv` empty cap (`USER-05` stays unticked), and x86_64 live gates on `ac8d41bc` (CI / Linux host). `09-14-SUMMARY.md`.*
- [x] 09-16-PLAN.md — `RFSTACK`: a thread runs on the stack pages of the thread that spawned it (`STD-04`)
  *Placed 2026-12-05 at the owner's word ("The std gap needs to be closed in the kernel") — after the suite's plans were written, and before them — and executed the same day on the branch `plan-09-16-rfstack`, none of it on `main`: `82d8a08` the kernel half (`RFSTACK`, r9's own, shares the parent's Stack-kind pages with the child, the Tos page excepted, and starts it on the stack pointer of its second argument; a page shared this way is never paged out while either holds it; x86_64's exec seed under the Tos page), `ec706d4` the leg (thrtest's four scope checks, red first: `09-16-RED.log`), `d700082` the std half (`raw::rfork_stack`, the trampoline gone), `569d43f` the documents. Verified from a clean worktree at the tip: the std gate's 178 stages under KVM twice and TCG once, thrtest's twenty checks; 1,602 host tests; aarch64's host tests on both cfg legs; the 18 gates. The kernel half was shown as one diff for the owner's word (`09-16-RFSTACK-DIFF.patch`, `09-16-SUMMARY.md`) and landed 2026-12-06 at the owner's word, on `main` as `56b036a` the kernel half, `100c9f5` the leg, `331b5d3` the std half and `2e68179` the documents — `main` had been published past the branch's base, so the branch went onto `main`, its conflicts with plan 09-17 resolved inside the leg's and the documents' commits.*
- [x] 09-17-PLAN.md — `std::alloc`'s large buffers in one shared segment (`STD-06`)
  *Placed 2026-12-05 beside plan 09-16 and executed 2026-12-06 at the owner's word ("Build the STD-06 allocator half"), on `main` and not pushed: `fa0d0d0` the floor and the leg — a layout of two mebibytes or more is whole pages of one `shared` segment with `SG_CEXEC`, attached once at a process's first allocation; a table of 1,024 spans under the allocator's lock; `segfree(2)` outside it; dlmalloc over the break for the rest and for what the segment cannot serve; `/bin/alloctest`, twelve checks, fork-cost first — and `c49fa64` the documents (UNSAFE-AUDIT's delta, HowItWorks, the README).  RED first: six of the checks red on `main`'s allocator under KVM and TCG (`09-17-RED.log`); GREEN from a clean worktree: the std gate's 199 stages under KVM twice and TCG once, 1,598 host tests, the 18 gates, both swap gates.  STD-06 ticked (`09-17-SUMMARY.md`).*
- [x] 09-18-PLAN.md — Native ELF64: the image as a table of loadable segments, and the kernel loads what the toolchain links (`STD-K06`, `STD-01`)
  *Placed 2026-12-06 at the owner's word ("I want to reverse my decision on only supporting `a.out` binaries, as we should execute our rust userland binaries as ELF64 natively for better metadata and debug handling") and executed 2026-12-06 and 2026-12-07 on the branch `plan-09-18-elf64` over `main` at `5f24203` and landed 2026-12-07 at the owner's word, twelve commits: `770a9ac` the loadable-segment table and `SegKind::Rodata` (kind 7) beside the three ranges; `08f3677` to `7ed50b1` every consumer, the three ranges leaving `Segments` in the last; `004dc84` the ELF64 reader; `a1d5e98` the sniff — any static ELF64 by its program headers, each load with exactly its own permission, `a.out` staying for Harvey's binaries; `7c103f6` the toolchain — every r9-built program the ELF64 itself, with its symbols and no DWARF, `elf2aout.rs` deleted, `cargo xtask symbolize`; `7f290b0` the legs — `elftest` in the std gate (259 stages) and in aarch64's swap gate; `2c3ee55` elftest's stubs documented; `7b3ec78` two comments of xtask's that still said `a.out`.  Verified from a clean worktree at each commit (the host suite to 1,707 passed, aarch64's host tests 124 and 140, clippy's warning sets identical to `main`'s on four legs; the quick gate, the std gate, both swap gates, aarch64's smoke gate and boot-test).  RED kept (`09-18-RED.log`): the programs as ELF on `main`'s kernel, and each leg under a kernel mutation.  The kernel half was one diff for the owner's word (`09-18-ELF64-DIFF.patch`, `09-18-SUMMARY.md`); landed by a fast-forward, every commit keeping its hash, and STD-K06 ticked.*
- [x] 09-19-PLAN.md — The std's service surface: `std::os::fd`, `std::os::r9`, the fork, `r9-9p` and the service leg (`STD-02`, `STD-05`)
  *Executed and landed on `main` (2026-12-08, fast-forward over `ba28971`, pushed at the owner's word; no kernel byte changed; landing pass `verify-all.sh`: 6/6 builds, host 1804/0/4, aarch64 124/147, quick KVM/TCG, std KVM/TCG 323 stages, 16/16 flake gates): `10794b4` signature directories in `xtask/src/overlay_lints.rs` (D-22, `SIGNATURES = ["os/fd", "os/r9"]`) and `std::os::fd` (edit #27); `7cb6173` `std::os::r9` (`bind`, `unmount`, `mount`, `rfork_self`, `post_service`, `OpenOptionsExt`, `PermissionsExt`, edit #28); `ce15ec9` `std::os::r9::{fork, wait, WaitMsg}` with `alloc::left_the_parent()` detaching the parent's shared arena; `437f24a` `examples/r9-9p` (`#![forbid(unsafe_code)]`, 9P2000 codecs, framing and `serve` loop, 48 tests with 78 donor answers in `tests/donor.txt`, pinned against Harvey's C as compiled over 516,929 codec cases and 64,190 serve conversations with 0 differences); `3f6a2a2` `examples/srvtest` (28 checks — mounting a Rust 9P server on `/mnt`, 64 KiB each way through `std::fs`) and leg 4k in the x86_64 std gate (323 stages KVM and TCG).  Verified from a clean worktree at every commit: host suite 1804 passed / 0 failed / 4 ignored, clippy IDENTICAL ×4, `std-kvm`/`std-tcg` 323 stages, both swap gates, both x86_64 storage gates (`sd-x64` 80, `sd-high-frames-x64` 88), 17 mutations caught (`09-19-RED.log`), and detached-thread scratch reading for plan 06-01 (outlives `main`).  Four kernel findings recorded (dup value-copy, head-only union listing, unmount-by-name refused, mounted pipe held past unmount); three — the listing, the unmount by name and the pipe's end — are fixed 2026-12-08 by plan 13-01's deferred fix list (`13-01-DEFERRED-SUMMARY.md`).  `09-19-SUMMARY.md`.*
- [x] 09-15-PLAN.md — The phase's records and the owner's stop
  *Executed 2026-12-10: `STD-01`..`STD-07` and `STD-K01`..`STD-K06` all ticked with evidence in `REQUIREMENTS.md`; `UNSAFE-AUDIT.md` reconciled mechanically (29 overlay files: 84 blocks, 45 fns, 6 impls, 1 extern, 2 `global_asm!`, 0 undocumented, `overlay_lints` 9/9 PASS; aarch64 kernel +1 documented block in `exec.rs`); `HowItWorks.md`, `sys/src/libstd_r9/README.md`, and `upstream/RESULTS.md` synced for dual-arch parity; owner stop package written at `09-OWNER-STOP.md` and `09-15-SUMMARY.md`. Phase 9 complete (20/20).*

**Open questions**: How `std` is built for the r9 target (custom target JSON with `-Zbuild-std` against the pinned nightly versus another mechanism) is a planning decision. `elf2aout` lands here, not in Phase 15, because the Phase 9 gate cannot be met without it; Phase 15 runs the same tool natively. Landing site `sys/src/libstd_r9/` does not exist at HEAD.
*Settled 2026-11-29 by the owner (the ten decisions in the phase's `09-CONTEXT.md`, D-01 to D-10):* `std` is upstream `std` with an r9 overlay under `sys/src/libstd_r9/`, Plan 9 syscalls directly; the phase carries its kernel prerequisites as leading plans (STD-K01 to STD-K05, amended into the requirements before planning): the exit sweep, a wall clock on x86_64 and `#c/bintime`, the `segattach` family armed (IG-D03 amended), TCP and UDP over IPv6 (moved forward from Phase 6's third wave), and the manifest's new-path Rust member; r9-built programs enter the chain image (HARN-05 amended); TLS is software, through each thread's Tos page; a Rust process spells its exit code in its exit message; both architectures, x86_64 first; the suite is r9's own tests plus the upstream files that build.  The open question above is settled as the first mechanism.  *Superseded in part 2026-12-06 (D-21):* the converter is gone — plan 09-18 deleted `xtask/src/elf2aout.rs`, the kernel loading a static ELF64 itself — and Phase 15 wraps nothing.

#### Phase 17: Memory Reclaim — Eviction, Swap and Large Pages
**Goal**: Anonymous memory is reclaimed under pressure without a fault failing — the page cache chooses its victims by a clock, anonymous pages page out to compressed RAM and, later, to a block device, and dense shared segments run on 2 MiB pages — on q35 and virt at two CPUs.
**Depends on**: Phase 5, plan 09-05b.  It runs beside Phase 9 (owner, 2026-12-01: the shared-segment plan "is foundational to our goals"; the std's remaining plans wait for it).
**Requirements**: MEM-19, MEM-20, MEM-21, MEM-22, MEM-23, MEM-24
**Success Criteria** (what must be TRUE):
  1. The page cache has no FIFO queue: a victim is the coldest entry of a home block, found in one cache line, and a page touched since its block was last swept is not chosen while an older one shares the block.
  2. A kernel process runs — the pager — created by a call other kernel workers can make, blocking and waking through one registry.
  3. A private page and a shared segment's page page out to compressed RAM, with a checksum in every unit, and come back byte for byte; a fault under pressure pages out its own process's pages before it dies naming the tier; a fork's child sees its parent's swapped pages.
  4. `#c/swap` reads the donor's status block, `start` kicks the pager, and a boot token sizes the pool.
  5. A frame the pager clears is not overwritten until every CPU has passed the epoch; an explicit unmap still flushes first.
  6. A 2 MiB window of a shared segment takes an aligned block at its 64th fault, one leaf for every holder, on both architectures; it leaves and returns to swap as one unit.
**Plans:** 3/3 executed and pushed (with every follow-up to date, `origin/main` = `a137ec8`, CI green on both workflows)

Plans:
- [x] 17-01-PLAN.md — The clock sweep in the page cache (`MEM-19`, done 2026-12-02; `b660255`, `25f97d7`, `67b4107`)
- [x] 17-02-PLAN.md — Swap at 4 KiB: the kernel process, the epoch, compressed RAM, the pager, `#c/swap` (`MEM-20`, `MEM-21`, `MEM-22`, `MEM-23`, done 2026-12-02; `c23947b`..`cd86953`, `17-02-SUMMARY.md`; GREEN twice on both arches at `-smp 2`, 10/10 regression gates, Miri clean)
- [x] 17-03-PLAN.md — The 2 MiB block class: allocation, not collapse (`MEM-24`, done 2026-12-03; `44e11be`..`5667d8f`, `17-03-SUMMARY.md`; GREEN twice on both arches at `-smp 2`, 10/10 regression gates, the large-memory series to 128G; one clause of `MEM-24` amended by the plan and confirmed by the owner)

**Open questions**: Edits under `port/src` need owner approval (diff-first throughout).  A block device tier, swap to a file server and authenticated disk units wait for Phase 13's driver, the std and factotum (D-02, D-12 of the phase's `17-CONTEXT.md`).

### ✅ v3.3 Harvey Userland Port - Track P (Code Complete on `main`)

**Milestone Goal:** The Harvey kernel devices, base CLI and complex userland run as idiomatic Rust, and the system boots to rio with Harvey C binaries present only as the named bootstrap set (the C compilers and classic APE).

- [x] **Phase 10: Stage P1 - Track P Kernel Devices** - `#c #d #e #s #| #I #p` at Harvey parity, safe Rust (`KDEV-01..05` complete; `retire-check --strict` 5/5 PASS)
- [x] **Phase 11: Stage P2 - Track P Base CLI** - `rc`, `bind`, `mount`, `cat`, `echo`, `ls` in Rust, removed from the fallback manifest (`CLI-01..07` complete)
- [x] **Phase 12: Stage P3 - Track P Complex Userland** - `sam`, `rio`, `upas`, `factotum` and the remaining userland and libraries ported/retired (`5ec783d0`, `0` `HARVEY_REMAINING`; `USER-01..03`, `USER-05`, `USER-06` complete)

#### Phase 10: Stage P1 - Track P Kernel Devices
**Goal**: The kernel devices `#c`, `#d`, `#e`, `#s`, `#|`, `#I` and `#p` are complete, safe Rust at parity with Harvey, so Harvey userland needs nothing from a C device.
**Depends on**: Phase 5 (also the Phase 1 harness); may run concurrently with Phases 6 and 7
**Requirements**: KDEV-01, KDEV-02, KDEV-03, KDEV-04, KDEV-05
**Success Criteria** (what must be TRUE):
  1. A committed parity inventory compares Harvey's devtab with r9's devices for the seven devices, with no open gaps.
  2. Harvey's tier sweeps and the boot-to-rio gate pass with these devices, with no regression at any commit.
  3. `#I` serves the `/net` conversation interface (clone, ctl, data, listen, UDP headers) and `#p` serves the `/proc/<pid>` files that process tools read.
  4. Device logic in these seven devices contains no `unsafe`, with any floor exceptions documented.
**Plans**: Complete on `main` (`phase-10/kdev-parity` & `phase-10/devip-parity` merged; verified safe Rust by `UNSAFE-AUDIT.md` and `tools/retire-check --strict` `RETIRE-01` PASS; `KDEV-01..05` ticked).
**Open questions**: Several of these devices already exist in Rust under `port/src/` at HEAD (devcons, devdup, devenv, devsrv, devpipe, devip, devproc), so this phase is the parity gap, measured at planning time. Edits under `port/src` need owner approval.

#### Phase 11: Stage P2 - Track P Base CLI
**Goal**: The everyday command line (`rc`, `bind`, `mount`, `cat`, `echo`, `ls`) runs as Rust binaries and the Harvey versions leave the image.
**Depends on**: Phase 9, Phase 10
**Requirements**: CLI-01, CLI-02, CLI-03, CLI-04, CLI-05, CLI-06, CLI-07
**Success Criteria** (what must be TRUE):
  1. The system boots to rio with `rc`, `bind`, `mount`, `cat`, `echo` and `ls` running as Rust binaries from the image and no Harvey copies of them present.
  2. Harvey's boot and rc scripts run unmodified under the Rust `rc`, and the Harvey tier sweeps that exercise these tools pass.
  3. The fallback manifest no longer lists the six tools, and each swap was its own commit with the golden gate green.
**Plans**: 15/15 executed on `plan-11-base-cli` (`11-01`…`11-13` plus the inserted `11-03a` and `11-12a`; `11-PLAN-INDEX.md` holds the DAG, the swap set, the source audit and the stop rules). `11-01` is the leading std-seam plan (D-03: the `FileAttr` tail and `MetadataExt`, `os::r9::exit`, `CommandExt::exec`, `on_note`, a byte `aname`). `11-02`…`11-06` are the leaf swaps in D-06's order (`cat`, `echo`, `ls`, `bind`, `mount`; `clitest` and the bind/mount live legs). `11-07`…`11-12` are `rc` (lexer, parser, expansion/glob/here, interpreter, builtins/startup/traps, then the swap with the unmodified `rcmain`, DEL, the `cpurc` ladder, the here-document suite leg and the tier sweep). `11-13` is the parity audit, the phase records, the CLI ticks and the blocking owner stop; nothing lands or is pushed before the owner's word. The work is on `plan-11-base-cli`; `11-OWNER-STOP.md` carries the evidence table, the refusals, the golden state and the landing question.
- [x] 11-12a-PLAN.md
- [x] 11-03a-PLAN.md
- [x] 11-01-PLAN.md
- [x] 11-02-PLAN.md
- [x] 11-03-PLAN.md
- [x] 11-04-PLAN.md
- [x] 11-05-PLAN.md
- [x] 11-06-PLAN.md
- [x] 11-07-PLAN.md
- [x] 11-08-PLAN.md
- [x] 11-09-PLAN.md
- [x] 11-10-PLAN.md
- [x] 11-11-PLAN.md
- [x] 11-12-PLAN.md
- [x] 11-13-PLAN.md
**Open questions**: None recorded.

#### Phase 12: Stage P3 - Track P Complex Userland
**Goal**: The remaining Harvey userland, including `sam`, `rio`, `upas` and `factotum`, runs as Rust, and the system boots to rio with no Harvey C binary in the image other than the named bootstrap set.
**Depends on**: Phase 11
**Requirements**: USER-01, USER-02, USER-03, USER-05, USER-06
**Success Criteria** (what must be TRUE):
  1. `sam`, `rio`, `upas` and `factotum` run as Rust binaries and the golden gate reaches a rio session on q35 with the Rust `rio`.
  2. The fallback manifest holds no C userland binary and no library object except the named bootstrap set (Harvey's `6c`, `6a`, `6l` and classic APE), and the root image boots to rio.
  3. Every Harvey command or library that was not ported has a recorded retirement reason.
**Plans**: Complete on `main` (`a486d7f4` mkfile inventory; Waves U1–U6 multi-call Rust CLI crates + upstream refactors; Manifest Swaps Waves 1, 2A, 2B, 2C, smoke-init, and Wave 3 landed through `5ec783d0`; `0` `HARVEY_REMAINING`; native ARM64 `rio` desktop & per-window `/dev` through `ad074146`; `USER-01..03`, `USER-05`, `USER-06` ticked; `q35` golden gate re-run on Linux host venue).

### v3.4 Storage and Graphics (Planned)

**Milestone Goal:** Content-addressed storage with snapshots and garbage collection, sized for hundreds of terabytes and for names longer than 2048 characters, runs on the cluster and passes the permission suites, and rio renders hardware-accelerated 3D.

- [ ] **Phase 13: Guide Phase 6 - Storage Engine and Cluster Permission Suites** - BLAKE3 Venti, Chained-TPHT score index, Fossil snapshots, GC with TRIM, permission suites on minimega; the storage engine sized for the owner's target (SCALE-03, STOR-08 to STOR-14)
- [ ] **Phase 14: Guide Phase 7 - Graphics (#G Venus and draw(3) Host Blit)** - native `devdraw`, VirtIO-GPU Venus, host blit, hardware triangle in rio *(14-01 live wiring landed 2026-12-12; GFX-01..04 green, GFX-05's virglrenderer leg venue-gated)*

#### Phase 13: Guide Phase 6 - Storage Engine and Cluster Permission Suites
**Goal**: Storage is content-addressed by BLAKE3 with deduplication, snapshots and garbage collection, the cluster's permission, lease and federation behaviour is verified on a 12-node testbed, and the engine is sized for the owner's target: hundreds of terabytes, names longer than 2048 characters.
**Depends on**: Phase 5, Phase 6, Phase 12
**Requirements**: STOR-01, STOR-02, STOR-03, STOR-04, STOR-05, STOR-06, STOR-07, STOR-08, STOR-09, STOR-10, STOR-11, STOR-12, STOR-13, STOR-14, SCALE-03, PERM-01, PERM-02, PERM-03, PERM-04, PERM-05
**Success Criteria** (what must be TRUE):
  1. Writing identical content twice stores one block and reads back by score, the score is the same before and after compression, and round trips across compression tiers return identical bytes.
  2. A score lookup verifies the full 32-byte score, so a collision on the folded 64-bit hint never returns the wrong data.
  3. A Fossil snapshot sends its surviving roots to Venti, mark-and-sweep reclaims unreferenced blocks, and TRIM is issued for contiguous purged runs.
  4. PT Suites 1, 2 and 3 pass on the minimega testbed: pair and team file sharing with group leadership, lease coherence with anti-splicing, and two-domain federation with unregistered users mapped to UID 9999.
  5. PT Suite 5 (mail and chat visibility) passes, or has been explicitly deferred.
  6. The engine is sized for the owner's target (SCALE-03): every block, arena, offset and size field is 64 bits wide and host tests round-trip values past 32 bits through the on-disk format (STOR-08); a file past 4 GiB is written across a 300 TiB sparse device, read back whole and removed (STOR-09); the engine's structures take their size from the store and the machine, outside the fixed kernel heap, and a line names each size and what set it (STOR-10).
  7. On the same store a path and an element name of 2100 characters are created, found, renamed and removed (STOR-11) and a directory of at least 10,000 entries is listed, looked up and pruned without loss (STOR-12); device memory is mapped above 4 GiB and DMA reaches frames above 4 GiB, or the plan records why a leg could not be run and what replaced it (STOR-13).
  8. A guest's bytes persist across a kill of the guest: virtio-blk disks and `#S` on both architectures, each disk byte for byte the host's model after QEMU is killed outright and again after a second boot that wrote nothing, in an 8 GiB guest with the disk's BAR and its DMA pages above 4 GiB included (STOR-14).
**Plans**: nine plans, 13-01..13-09, executed on the branch `phase-13-venti-fossil` (nothing pushed).  13-01 — virtio-blk and `#S` (STOR-14, with STOR-13's storage half): executed 2026-12-07 on the branch `plan-13-01-virtio-blk` and landed on `main` the same day at the owner's word, its kernel half shown first as one diff (`13-01-DIFF.patch`, `13-01-SUMMARY.md`).  The plan's six deferred kernel fixes — a union directory's listing, errstr(2)'s write half, `#c/sysname`, namec's error words with a mount's walk passthrough, unmount by a service's name, and a mounted pipe's kernel end — are built and verified on `plan-13-deferred-fixes` over `main` at `2e47428` (`0711c42`..`c6c1c66`; `13-01-DEFERRED-DIFF.patch`, `13-01-DEFERRED-SUMMARY.md`), each red first; landed on `main` and pushed 2026-12-08 on the owner's standing word (`13-CONTEXT.md`, D-07), the landing pass `verify-all.sh` green on the landed tip the same day.  13-02 — the engine crates, BLAKE3 scores, the 64-byte tag, the Chained-TPHT index and the store: done 2026-12-11/12 (STOR-01/02/03/07/08).  13-03 — the Fossil file tree, the directory format and the cache: done 2026-12-12 (STOR-11/12's host halves).  13-04 — Son/Father snapshots and the snapshot view: done 2026-12-12 (STOR-05).  13-05 — structured-zstd and the two-tier compression: done 2026-12-12 (STOR-04, the owner's codec choice D-20).  13-06 — mark-and-sweep GC, per-arena Roaring and TRIM: done 2026-12-12 (STOR-06).  13-07 — the sizing plan, mount report and 300 TiB host proof: done 2026-12-12 (STOR-10's rule half, STOR-09's host half).  13-08 — `ventitest` and the four `#S` legs, staged in the chain image with `THIRD_PARTY_LICENSES.md`: done 2026-12-12.  13-09 — the live 300 TiB gate and the records: the driver, `nix/gates/venti-scale-x64.sh` and the `boot-r9-venti-scale-x64` app are built, but by the owner's D-35 (2026-12-12) the gate is **manual only and never runs in CI** — the owner has no hardware that backs a 300 TiB image, and CI must stay fast and cheap (not even a 1 TiB read-back runs there); the 180-minute TCG CI job is removed and the gate app remains for a capable venue (`R9_VENTI_IMG`), so STOR-09, STOR-11 and STOR-12 stay unticked.
- [x] 13-01-PLAN.md
- [x] 13-02-PLAN.md
- [x] 13-03-PLAN.md
- [x] 13-04-PLAN.md
- [x] 13-05-PLAN.md
- [x] 13-06-PLAN.md
- [x] 13-07-PLAN.md
- [x] 13-08-PLAN.md
- [x] 13-09-PLAN.md

**Open questions**: W8 (UID 0 `adm` versus `glenda`), W9 (`alice` present but test needs her absent) and W10 (Suite 3 mounts `venti03` across VLANs with no route) remain, as does note N6 (`chat-rs` is defined in no document, so Suite 5 needs a definition or deferral); PT Suite 4 (crypto sibling isolation) is retired with software cryptographic memory, and snapshot GC is verified under SMP.  Decided: the `TagEntry` is exactly 64 bytes with the guide's nonce dropped, reversible to an 80-byte record if the owner later wants a per-block nonce (D-10); the engine lives in the landed `venti/` and `fossil/` crates (D-08); the in-memory index cannot cover 300 TiB, so `put` returns `IndexFull` at its named capacity and a disk-backed index is future work (D-11); STOR-09's reading is the 1 TiB + 4 GiB + 1 MiB file with 8 x 64 KiB extents, read whole in 16,842,768 chunks, 320.8 s on the host (D-31); the engine's structures take their sizes from the store and the machine under one budget with stated floors (D-27/D-28).  Remaining: the permission suites on minimega (`PERM-01`..`PERM-05`), STOR-13's engine/UEFI half (how a disk-backed root boots on a large machine), STOR-10's kernel-heap half, and the disk-backed index.  The live gate's CI venue has one open question: a runner workspace on ext4 caps a file at 16 TiB, so the 300 TiB image needs a filesystem that backs it or the owner's word for a different image format; the gate refuses with a named venue error rather than shrinking STOR-09.

#### Phase 14: Guide Phase 7 - Graphics (#G Venus and draw(3) Host Blit)
**Goal**: rio draws natively on q35 and a Vulkan program renders on the host GPU into a rio window without CPU copies.
**Depends on**: Phase 12
**Requirements**: GFX-01, GFX-02, GFX-03, GFX-04, GFX-05
**Success Criteria** (what must be TRUE):
  1. rio draws natively on q35 through the kernel `devdraw` and 2D framebuffer, with no drawterm client needed to see a window.
  2. VirtIO-GPU negotiates features 0, 3 and 4 and selects Venus capset 4, and `/dev/gpu/clone` yields a context whose `cmd`, `blob` and `fence` nodes work.
  3. Compositing two images that both have host resource ids stays in host VRAM through a host blit, and falls back to CPU memdraw otherwise.
  4. A hardware-rendered triangle appears in a rio window on QEMU.
**Plans**: one plan, `14-01` — the live wiring (GFX-01..GFX-04; executed 2026-12-12 on branch `phase-14/live-gpu-wiring`, nothing pushed): `virtio::GpuQueue` + `VirtioGpuBackend` (synchronous controlq, NO_INTERRUPT polling), the modern `1af4:1050` PCI probe and 2D scanout bind on both architectures (`aarch64/lib/config_virtgpu.toml`, `x86_64/lib/config_q35gpu.toml`), `#G`/`#i` `namec` dispatch, the 5-argument `segattach` `"gpu"`/`"gpu-blob-<ctx>-<slot>"` class, and the `gates/gpu/` live smoke (aarch64 ×2 green; q35 build green, its live leg the x86_64-linux venue). GFX-05's `virtio-gpu-gl-pci` triangle remains for a virglrenderer host (`gates/gpu/README.md`); the pinned QEMU has no such device model.
**Open questions**: The `#G` QID path wording ("upper 24 bits") is governed by the formula `((ctx_id & 0xFFFFFF) << 8) | (node_type & 0xFF)`. Edits under `port/src` need owner approval. The 2D fallback's scanout size is the gate's fixed 256×256 while the device's own mode is read through `GET_DISPLAY_INFO` (1280×800 under the pinned QEMU); a rio-sized scanout is the next phase's mode-set work. The Venus BLOB path needs the shared-memory BAR capability (`RESOURCE_MAP_BLOB`) that this wiring does not parse yet — host-mappable blobs are real shared segments but are not yet mapped into the device.

### v4.0 Self-Hosting and Harvey Retirement (Planned)

**Milestone Goal:** r9 compiles itself and Harvey is archived.

- [ ] **Phase 15: Guide Phase 8 - Self-Hosting Toolchain** - rustc, rust-lld, vendored APEX, Clang, r9 builds r9 (no converter since 2026-12-06: the kernel loads ELF64 itself, STD-K06)
- [x] **Phase 16: Final - Harvey Retirement** - deprecation checklist passes with Harvey absent (`retire-check --strict` 5/5 PASS), then Harvey is archived
- [x] **Phase 18: Post-Retirement Codebase Audit, Dead-Code Pruning and Comment Cleanup** - 5-wave parallel correctness audit (`18-01` baseline/Miri/scout, `18-02a` kernel core, `18-02b` daemons/storage/userland), dead-code pruning (`18-03`), strictly comment-only audit (`18-04`), and truth-source doc + `graphify` sync (`18-05`) — completed 2026-12-15 (`79513238`)

#### Phase 15: Guide Phase 8 - Self-Hosting Toolchain
**Goal**: r9 builds its own kernel and userland on r9, with Rust, C and C++ toolchains running natively.
**Depends on**: Phase 9, Phase 12, Phase 13
**Requirements**: SELF-01, SELF-02, SELF-03, SELF-04, SELF-05, SELF-06
**Success Criteria** (what must be TRUE):
  1. `rustc` compiles a Rust program on r9, `rust-lld` links it to a static ELF64, the kernel loads it itself (until 2026-12-06 an in-tree tool wrapped it into `a.out`; D-21), and it runs.
  2. Modern C++/LLVM tooling builds with Clang against the vendored `vendor/apex/` runtime and runs on r9.
  3. Harvey's `6c`/`6a`/`6l` and classic APE run on r9 as carried bootstrap binaries and still build native Plan 9 C software, and the two C runtimes are never mixed in one binary.
  4. r9 compiles its own kernel and userland on r9, and the resulting system boots to rio.
**Plans**: Partial on `main` — `SELF-03` (`vendor/apex/` runtime `36370f26` + live APEX gate & stage-0 prep `39b8adf1`) and `SELF-05` (carried `6c`/`6a`/`6l` + APE bootstrap gate & license audit `600d6d0c`, vendored under `sys/bootstrap/` in `e96f4be2`) are complete and ticked; native `rustc` (`SELF-01`), `rust-lld` (`SELF-02`), Clang/LLVM (`SELF-04`), and on-r9 self-compilation (`SELF-06`) remain to be planned and executed.
**Open questions**: `vendor/apex/` is now landed with syscall stubs decoupled from Harvey (`sys/bootstrap/` carries the frozen headers); remaining work is cross-building and running `rustc`, `rust-lld`, and Clang natively on r9 (`tools/r9-toolchain/STAGE0-SELFHOST.md`).

#### Phase 16: Final - Harvey Retirement
**Goal**: Harvey is no longer needed and is archived read-only.
**Depends on**: Phase 14, Phase 15 (and transitively every earlier phase)
**Requirements**: RETIRE-01, RETIRE-02, RETIRE-03, RETIRE-04, RETIRE-05
**Success Criteria** (what must be TRUE):
  1. Every device in the devtab is safe Rust, confirmed by an inventory scan that covers more than the seven Stage P1 devices.
  2. The root image contains no Harvey C binary other than the named bootstrap set (`6c`, `6a`, `6l` and classic APE), confirmed by the fallback manifest and an image scan.
  3. With the Harvey tree absent, `rustc` and `rust-lld` run natively, modern C++/LLVM builds via Clang against `vendor/apex/`, and the bootstrap set r9 carries (Harvey's C compilers and classic APE, as binaries) still builds native Plan 9 C software.
  4. Every composed gate that Harvey's flake hosted (boot-r9-x64 smokes, net smoke, auth, drawterm, rio) runs from the r9 repo without Harvey, and the golden-invariant gate is green.
  5. `vendor/harvey/` is removed, the Harvey repository is archived read-only, and the r9 README carries the deprecation banner.
**Plans**: `16-01` — the final cutover, executed 2026-12-14 on branch `phase-16/retire-04-final-cutover` (nothing pushed): the carried `6a`/`6c`/`6l` and `7a`/`7c`/`7l`, their `u.h`/`ureg.h` headers, `libc.a` and the pinned Plan 9 `sys/include` are vendored under `sys/bootstrap/`; the six manifest entries moved to `source = "workspace"` and `retire-check` classifies them as `CARRIED_BOOTSTRAP`; all 40 `nix/gates/*.sh` scripts are Harvey-free; the xtask env resolver was replaced by `xtask/src/bootstrap.rs`; `inputs.harvey` left `flake.nix` and `flake.lock` (the authdomain generator's sources are vendored under `nix/authdomain-gen/`); and the README carries the retirement banner. `retire-check --strict` is 5/5 PASS.
**Archive record (RETIRE-05)**: Harvey is retired and archived read-only in this repository. The in-tree record is the README banner plus the empty `vendor/harvey/`; the upstream `requaos/harvey` repository's archive state is external to this checkout and is the owner's action. The last consumed pin is `c697666ba315f137ca2fd11768f835d04bd9f018` (`sha256-VhB2RKggOVWGNjiMHC0s6OMK7q3khwskByCyaTFbKwg=`).
**Open questions**: The checklist was amended on 2026-11-25: the C compilers and classic APE are not ported, so they remain as carried bootstrap binaries and "zero Harvey C binaries" no longer applies to them; the supply now lives in `sys/bootstrap/`. Note N4 (the composed gates are the main hidden dependency) is closed: every composed gate runs from the r9 repo alone. Archiving the upstream Harvey repository and any push need explicit owner approval.

#### Phase 18: Post-Retirement Codebase Audit, Dead-Code Pruning and Comment Cleanup
**Goal**: Systematically harden the post-retirement codebase through a blast-radius-ordered bug audit (kernel core → daemons/storage → shell/CLI/GUI/tools), prune dead code and retired scaffolding, tighten inline comments in strictly comment-only commits against the corrected code, and reconcile `UNSAFE-AUDIT.md`, `HowItWorks.md`, `README.md`, `WINDOWS.md`, and `graphify-out/`.
**Depends on**: Phase 16 (and Phase 17)
**Success Criteria** (what must be TRUE):
  1. Mechanical baseline (`cargo xtask check`, `clippy`, `test`, `miri`, `ureg-check`, `rfork-header --check`, `retire-check --strict`, `audit_licenses.py`, and live `boot-r9-smoke`) is green.
  2. All four bug-audit tiers (`W2-T1A..C`, `W2-T2A..C`, `W2-T3A..B`, `W2-T4A..C`) land as atomic `RED → GREEN` commits with regression tests and pass the coordinator gate.
  3. Unused `#[allow(dead_code)]` items, retired bring-up shims, and stale stubs are pruned (`W3-A..D`) with zero compiler/test regressions.
  4. All source comments are audited in strictly comment-only commits (`W4-A..F`, zero AST/code diffs) keeping verified `// SAFETY:`, `LockRank`, and hardware/ABI invariants concise while removing stale phase-diary prose.
  5. `UNSAFE-AUDIT.md`, `HowItWorks.md`, `README.md`, `.planning/WINDOWS.md`, and `graphify-out/` match the final audited tree (`W5-A..B`).
**Plans**: `.planning/phases/18-post-retirement-audit-dead-code-and-comment-cleanup/18-PLAN-INDEX.md` & `18-STATE.md` (imported from Antigravity session `1286316f-b45c-4d42-bab3-85626dfacac9` on 2026-12-14):
- [x] `18-01` (Wave 1) — Baseline mechanical checks, Miri (1,280 runs), live smoke (58/58), and static hitlist scout (`W1-A..C`)
- [x] `18-02a` (Wave 2A) — Kernel core bug audit (`W2-T1A..C`, `W2-T2A..C`; 45 commits merged on `main` `4dc59c5f`..`e2940a80`)
- [x] `18-02b` (Wave 2B) — Daemons, storage, shell, CLI, GUI & host tools bug audit (`W2-T3A..B`, `W2-T4A..C`; 41 commits + 4 integration fixes merged on `main`; Coordinator Gate + live `boot-r9-smoke` PASS)
- [x] `18-03` (Wave 3) — Prune dead code & retired scaffolding (`W3-A..D`; 12 commits across 4 merges `9e11bb63`..`4b82766c`)
- [x] `18-04` (Wave 4) — Strictly comment-only audit (`W4-A..F`; 6 merges `568b3e24`..`de29ffc2` + doc fixes `cc016297`, `34ec05da`; `check`/`clippy`/`test` 3,187 passes & ARM64 QEMU smoke PASS)
- [x] `18-05` (Wave 5) — Truth-source doc & `graphify` sync (`W5-A` `b93215a7`: `UNSAFE-AUDIT.md` + `HowItWorks.md`; `W5-B` `79513238`: `README.md` + `.planning/WINDOWS.md`; `graphify-out/` rebuilt at `79513238`)

### v4.1 Datacenter Discovery, Binary Wire Producers and Telescope Indexing (Planned)

**Milestone Goal:** Extend r9's mesh discovery to routed datacenter fabrics, serve zero-copy `EXT_OBINARY` structured views across kernel synthetic devices and userland services, and add batch-built immutable full-text search over Venti snapshots via `telescope`.

- [ ] **Phase 19: Datacenter Discovery, `EXT_OBINARY` Producers and `telescope` Indexing** - live routed `[ff05::9:9]!9999` site-local discovery (`SITE-01`), general `EXT_OBINARY` producers on `/proc`, `#G`, `/net` and `telescope` (`OBIN-01`), and `telescope` Elastic-Hashing full-text indexer over Venti snapshots (`TELE-01`)
- [x] **Phase 20: Modern `rc` Shell, True-Color / Nerd Font Terminal and Native `starship.toml` Prompt Engine** - 24-bit true color & TTF Nerd Fonts in `rio`/`vt` (`SHL-01`), interactive `rc` syntax highlighting/Tab completions/autosuggestions (`SHL-02`, `SHL-03`), native `r9-starship` binary/daemon reading `starship.toml` (`SHL-04`), and `r9pkgs` + `r9-nixcfg` + `r9-rebuild` declarative realization (`SHL-05`)

#### Phase 19: Datacenter Discovery, `EXT_OBINARY` Producers and `telescope` Indexing
**Goal**: Validate IPv6 site-local multicast service discovery across routed multi-hop topologies, expose aligned zero-copy `EXT_OBINARY` structured producers from `/proc`, `#G`, `/net`, and `telescope` alongside existing ASCII views, and build `telescope` — an immutable batch full-text inverted index over historical Venti snapshots backed by Elastic Hashing.
**Depends on**: Phase 6 (`DIST-09..11`, `WIRE-02`), Phase 13 (`venti/` & `fossil/` snapshots), Phase 14 (`#G`), Phase 18
**Requirements**: SITE-01, OBIN-01, TELE-01
**Success Criteria** (what must be TRUE):
  1. `beacon` and `discover` exchange Ed25519-signed `MeshBeaconV1` frames over IPv6 site-local multicast `[ff05::9:9]!9999` across a routed multi-hop / multi-switch test topology with hop-limit enforcement, duplicate suppression, and CRL pruning (`SITE-01`).
  2. Opening `/proc`, `#G`, `/net`, and `telescope` synthetic files with `EXT_OBINARY` (`1 << 4`) returns bounds-checked, 8-byte-aligned binary struct views (`#![forbid(unsafe_code)]` codecs) with ASCII reads unchanged and unaligned/truncated inputs refused cleanly (`OBIN-01`).
  3. `telescope` indexes historical Venti snapshots in batch into an immutable Elastic-Hashing inverted index (`#![forbid(unsafe_code)]`, $O(\log \delta^{-1})$ probe bound), stores index artifacts by BLAKE3 score, and serves low-latency term queries over 9P in both ASCII and `EXT_OBINARY` formats (`TELE-01`).
**Plans**: TBD (promoted from v2 on 2026-12-15)

#### Phase 20: Modern `rc` Shell, True-Color / Nerd Font Terminal and Native `starship.toml` Prompt Engine
**Goal**: Upgrade r9's interactive shell and desktop terminal with 24-bit true color and TTF Nerd Font Mono support, a capability-gated raw-mode `rc` line editor (lexer syntax highlighting, Tab completion, `$history` + completion ghost-text autosuggestions, and `fn prompt`), a native `#![forbid(unsafe_code)]` `r9-starship` binary/daemon reading standard `starship.toml`, and full `r9pkgs` + `r9-nixcfg` + `r9-rebuild` declarative configuration that generates `svc/starship.toml` while allowing manual user TOML overrides.
**Depends on**: Declarative desktop (`docs/r9-declarative-desktop-plan.md`), `r9pkgs` catalog, `r9-nixcfg`/`r9-rebuild` parity, Phase 18
**Requirements**: SHL-01, SHL-02, SHL-03, SHL-04, SHL-05
**Success Criteria** (what must be TRUE):
  1. `guitools::vt` and `rio`'s shell pane render 24-bit RGB SGR (`38;2;R;G;B` / `48;2;R;G;B`), 256-color, and TTF Nerd Font Mono + PUA fallback glyphs via `ShellFont` (`SHL-01`).
  2. Interactive `rc` toggles `/dev/consctl` `rawon`/`rawoff` on capable terminals to provide live `rc::lex` syntax highlighting, Tab completions (builtins, `fn`, `$path`, `/env`, filesystem + command specs), and `$history` + completion ghost-text autosuggestions, while leaving headless serial/expect gates cooked and untouched (`SHL-02`, `SHL-03`).
  3. `r9-starship` (`/bin/starship`) reads standard `starship.toml` (manual user file or Nix-generated `svc/starship.toml`), runs in both one-shot CLI and `/srv/starship` warm daemon modes, and integrates with `rc` via `fn prompt` + `$r9_cmd_ms` (`SHL-04`).
  4. `r9-starship` and `r9-nerd-fonts` are registered in `r9pkgs` (1:1 Nix/Rust parity), `programs.rc`, `programs.starship`, and `services.desktop.shell.{trueColor,font.source="ttf",font.fallbackPaths}` pass `tools/nixcfg-parity`, `r9-rebuild` materializes deterministic `svc/rc.cfg`, `svc/starship.toml`, and `svc/starship.rc`, and `audit_licenses.py` + `retire-check --strict` stay green (`SHL-05`).
**Plans**: [`docs/r9-modern-rc-and-starship-plan.md`](../docs/r9-modern-rc-and-starship-plan.md) (added 2026-12-19):
- [x] `20-01` (Wave 1) — 24-bit SGR in `guitools::vt` & `rio`, plus `fontdue` TTF/Nerd Font rasterizer & `fallbackPaths` in `rio/src/shellfont.rs` & `r9-desktop-config` (`SHL-01`)
- [x] `20-02` (Wave 2) — `rc` raw-mode `LineEditor` (`rawon`/`rawoff`), `rc::lex` syntax highlighting, Tab completions + menu, `$history` + completion autosuggestions, `fn prompt` + ANSI width math (`SHL-02`, `SHL-03`)
- [x] `20-03` (Wave 3) — Standalone `#![forbid(unsafe_code)]` `examples/r9-starship` crate: standard `starship.toml` parser, presets/palettes/24-bit styles, core + `r9_mesh`/`r9_generation` modules, CLI & `/srv/starship` daemon (`SHL-04`)
- [x] `20-04` (Wave 4) — `r9pkgs` (`r9-starship`, `r9-nerd-fonts`), `r9-nixcfg` + `nix/modules/r9/` (`programs.rc`, `programs.starship`), `r9-rebuild` (`svc/rc.cfg`, `svc/starship.toml`, `svc/starship.rc`), `nixcfg-parity` & live `aarch64` desktop gate (`SHL-05`)

### v4.2 9P2000.aead Resilience Program (Phases 21-27 Complete on aead/integration; Phases 28-30 Planned/In Progress)

**Milestone Goal:** Deliver the locked 9P2000.aead resilience program in phases P0-P6C: common protocol foundations, reliable datagram BulkPage, BulkPage multipath, RAS callbacks and binary producers, pager integrity manifests, NUMA-local allocation, lease correctness and durable sync, NVMe burst journal and asynchronous drain, rank-private checkpoint sharding, and I/O forwarding aggregation, without weakening legacy transport or the q35 boot-to-rio golden invariant.

**Documents:** locked specification [`docs/9p2000-aead-improvements-spec.md`](../docs/9p2000-aead-improvements-spec.md); detailed plan [`docs/9p2000-aead-improvements-implementation-plan.md`](../docs/9p2000-aead-improvements-implementation-plan.md); live status [`.planning/aead-execution-dashboard.md`](aead-execution-dashboard.md).

**Execution intake (P0.11, 2026-12-23):** These are new sequential GSD phase numbers 21-30 appended after completed Phases 1-20; no completed phase number is reused and existing execution state is unchanged. Local program labels map to GSD phases as follows. All feature masks default to zero; P0 advertised no feature bit until its implementing phase landed, and the P1/P3/P2/P4A/P5A feature bits that have now landed remain default-disabled behind explicit mount/server policy (`IMPLEMENTED_FEATURES = 0`); P4B has no wire feature bit. **P6B (shared-file reconstruction) is future work requiring a separately locked manifest specification; it has no GSD phase number or requirement ID yet.**

| Local label | GSD phase | Phase title | Requirement | Status |
|-------------|-----------|-------------|-------------|--------|
| P0 | 21 | Common Protocol Foundations | AEAD-01 | Complete on `aead/integration` 2026-12-23 (P0.1-P0.11 integrated; P0 gates green twice; feature bits remain zero; owner diff approval/main landing pending) |
| P1 | 22 | Reliable Datagram BulkPage | AEAD-02 | Complete on `aead/integration` 2026-12-23 (P1.1-P1.10 integrated, commits `fc887b83`..`116c853d`; 11/11 P1 gates green on host with default + scalar backends; feature bits implemented but default-disabled behind explicit policy, `IMPLEMENTED_FEATURES = 0`; owner diff approval/main landing pending; q35 venue evidence outstanding) |
| P2 | 23 | BulkPage Multipath Scheduling and Failover | AEAD-03 | Complete on `aead/integration` 2026-12-23 (P2.1-P2.7 integrated, commits `478198ac`..`c4286256` plus `2c664f1c` registration; 5/5 P2 gates plus integration/unit pins green on host with default + scalar backends; `FEAT_MULTIPATH` implemented but default-disabled behind explicit policy, `IMPLEMENTED_FEATURES = 0`; owner diff approval/main landing pending; q35 venue evidence outstanding) |
| P3 | 24 | RAS Callbacks and Binary Producers | AEAD-04 | Complete on `aead/integration` 2026-12-23 (P3.1-P3.7 integrated, commits `f4e580f1`..`3e8d91a7` plus `b22b308e` registration; 6/6 P3 gates green on host with default + scalar backends; RAS feature bit implemented but default-disabled behind explicit policy, `IMPLEMENTED_FEATURES = 0`; owner diff approval/main landing pending; q35 venue evidence outstanding) |
| P4A | 25 | Pager Integrity Manifests and Recovery | AEAD-05 | Complete on `aead/integration` 2026-12-23 (P4A.1-P4A.9 integrated, commits `a48b6644`, `ec6b7d7d`..`73b5ee5d` incl. `bdf3f20f`, plus `2c664f1c` registration; 7/7 P4A gates plus scope pin green on host with default + scalar backends; `FEAT_PAGE_MANIFEST` implemented but default-disabled behind explicit policy, `IMPLEMENTED_FEATURES = 0`; mount-specific `PageRefetcher` registration remains policy integration; owner diff approval/main landing pending; q35 venue evidence outstanding) |
| P4B | 26 | NUMA-Local Allocation | AEAD-06 | Complete on `aead/integration` 2026-12-23 (P4B.1-P4B.6 integrated, commits `99d547db`..`9d6bcd73` plus `b22b308e` registration; 6/6 P4B gates green on host with default + scalar backends; local optimization, no wire feature bit; owner diff approval/main landing pending; q35 venue evidence outstanding) |
| P5A | 27 | Lease Correctness and Durable Sync | AEAD-07 | Complete on `aead/integration` 2026-12-23 (P5A.1-P5A.7 integrated, commits `ce347b5d`..`609768d4` incl. `3eb78d00`/`b8fa51d6`, plus `2c664f1c` registration; 5/5 P5A gates green on host with default + scalar backends; `FEAT_BURST_FENCED_WRITES` implemented but default-disabled behind explicit policy, `IMPLEMENTED_FEATURES = 0`; P5B NVMe burst journal not implemented; owner diff approval/main landing pending; q35 venue evidence outstanding) |
| P5B | 28 | NVMe Burst Journal and Asynchronous Drain | AEAD-08 | Planned |
| P6A | 29 | Rank-Private Checkpoint Sharding | AEAD-09 | Planned |
| P6C | 30 | I/O Forwarding Aggregation | AEAD-10 | Planned |
| P6B | — (future) | Future Shared-File Reconstruction | — (future) | Future work; requires a separately locked manifest specification |

- [x] **Phase 21: P0 - Common Protocol Foundations** - exact wire documentation, feature-tail negotiation, detailed ingress outcomes, extension preservation, asynchronous callback infrastructure, and monotonic timer/config primitives; feature bits remain zero/disabled (`AEAD-01`; P0 complete on `aead/integration` 2026-12-23, P0 gates green twice, owner diff approval/main landing pending)
- [x] **Phase 22: P1 - Reliable Datagram BulkPage** - authenticated cumulative/selective ACKs, Stage-1-verified NACKs, exact-byte retransmission, bounded memory, standalone ACKs, backoff, and safe rekey draining (`AEAD-02`; complete on `aead/integration` 2026-12-23, 11/11 P1 gates green on host, feature bits default-disabled, owner diff approval/main landing pending, q35 venue evidence outstanding)
- [x] **Phase 23: P2 - BulkPage Multipath Scheduling and Failover** - four-route table per authenticated `MeshPeer`, per-stream/RPC affinity, one outstanding frame per stream, and exact-inner-packet failover (`AEAD-03`; complete on `aead/integration` 2026-12-23, 5/5 P2 gates plus integration/unit pins green on host, feature bit default-disabled, owner diff approval/main landing pending, q35 venue evidence outstanding)
- [x] **Phase 24: P3 - RAS Callbacks and Binary Producers** - typed `Tfault_event`/`Rfault_ack` callbacks over Control, bounded client event ring, `/dev/ras` devices, and `EXT_OBINARY` producer paths (`AEAD-04`; complete on `aead/integration` 2026-12-23, 6/6 P3 gates green on host, feature bit default-disabled, owner diff approval/main landing pending, q35 venue evidence outstanding)
- [x] **Phase 25: P4A - Pager Integrity Manifests and Recovery** - authority-bound `EXT_PAGE_MANIFEST` digests, ticket sidecars, commit-time verification, quarantine, and out-of-trap refetch (`AEAD-05`; complete on `aead/integration` 2026-12-23, 7/7 P4A gates plus scope pin green on host, feature bit default-disabled, owner diff approval/main landing pending, q35 venue evidence outstanding)
- [x] **Phase 26: P4B - NUMA-Local Allocation** - firmware-derived memory domains, domain-aware `port::palloc` pools, local-first allocation with remote fallback, and superpage domain boundaries (`AEAD-06`; complete on `aead/integration` 2026-12-23, 6/6 P4B gates green on host, no wire feature bit, owner diff approval/main landing pending, q35 venue evidence outstanding)
- [x] **Phase 27: P5A - Lease Correctness and Durable Sync** - propagated lease generations, exclusive-owner revocation, complete dirty tracking, `EXT_LEASE_FENCE`, and `Tsync`/`Rsync` four-tier durability (`AEAD-07`; complete on `aead/integration` 2026-12-23, 5/5 P5A gates green on host, feature bit default-disabled, P5B journal not implemented, owner diff approval/main landing pending, q35 venue evidence outstanding)
- [ ] **Phase 28: P5B - NVMe Burst Journal and Asynchronous Drain** - persistent block-journal format, flush/FUA propagation, journal-committed synthetic `Rwrite`, bounded drain worker, sticky errors, and recovery/quarantine (`AEAD-08`)
- [ ] **Phase 29: P6A - Rank-Private Checkpoint Sharding** - deterministic rank/layer selection with domain-separated BLAKE3, compound create-then-stream mutation, and explicit non-reconstruction rule (`AEAD-09`)
- [ ] **Phase 30: P6C - I/O Forwarding Aggregation** - upstream `ExportVfs` proxy with per-principal isolation, bounded forwarding queues, ordering, durability tiers, and generation fences (`AEAD-10`)

#### Phase 21: P0 - Common Protocol Foundations
**Goal**: Establish exact current wire documentation, feature negotiation, detailed ingress outcomes, extension preservation, asynchronous callback infrastructure, and timer/configuration primitives without enabling the new features.
**Depends on**: None
**Requirements**: AEAD-01
**Success Criteria** (what must be TRUE):
  1. Legacy mounts are unchanged, every advertised feature bit is zero unless its later feature is present, and all P0 gates pass twice (`aead_lease_callback_wire_exact_lengths`, `aead_negotiate_feature_mask_intersection_and_legacy_fallback`, `aead_negotiate_required_feature_downgrade_is_refused`, `aead_transport_ingress_reports_stage_generation_lane_and_seq`, `aead_control_callback_pump_services_idle_client_in_order`, `aead_userland_unknown_advisory_records_skip_cleanly`).
  2. Callback and ingress foundations have no behavior change for existing lease traffic beyond malformed-input rejection, and the RFC §6.3.3 body correction with strict checked `num_blocks * 8` range-length validation is current.
  3. The locked `Tversion`/`Rversion` optional tails (trailing lengths 0/4 and 0/2/6), feature-bit registry bits 0-5, intersection/dependency closure, legacy retry, and full-version-frame transcript absorption are documented; all feature bits remain disabled in P0.
**Gates (from implementation plan)**:
- `aead_lease_callback_wire_exact_lengths`
- `aead_negotiate_feature_mask_intersection_and_legacy_fallback`
- `aead_negotiate_required_feature_downgrade_is_refused`
- `aead_transport_ingress_reports_stage_generation_lane_and_seq`
- `aead_control_callback_pump_services_idle_client_in_order`
- `aead_userland_unknown_advisory_records_skip_cleanly`
**Plans**: In progress at execution intake (2026-12-23): P0.11 roadmap/requirements/state registration done; P0.10 threat model, RFC status matrix and docs done; P0.1-P0.9 tracked in `.planning/aead-execution-dashboard.md`.

#### Phase 22: P1 - Reliable Datagram BulkPage
**Goal**: Implement authenticated cumulative/selective ACKs, verified-payload NACKs, exact-byte retransmission, bounded memory, standalone Metadata ACKs, backoff, and safe rekey draining.
**Depends on**: Phase 21 (P0)
**Requirements**: AEAD-02
**Success Criteria** (what must be TRUE):
  1. All P1 scenarios pass twice on default/scalar backends, retained memory never exceeds policy, legacy peers never receive ACK opcodes/TLVs, and no application commit is inferred from transport ACK alone (`aead_transport_stage1_verified_nack_and_cum_ack`, `aead_transport_retransmit_exact_bytes_and_sequence_floor`, `aead_transport_sack_sentinel_and_retirement_arithmetic`, `aead_transport_standalone_ack_metadata_no_loop`, `aead_transport_duplicate_valid_frame_refreshes_ack_without_redispatch`, `aead_transport_retained_byte_and_sequence_backpressure`, `aead_transport_rekey_drains_client_and_server_bulk_directions`, `aead_transport_rekey_cancel_valid_in_either_direction_before_cutover`, `aead_transport_rekey_marker_cancel_crossing_fails_closed`, `aead_transport_rekey_never_resumes_cutover_generation`, `aead_transport_tlv_overhead_never_exceeds_msize`).
  2. `FEAT_DATAGRAM_WINDOW` and `FEAT_SACK_NACK` are enabled only by explicit mount/server policy after their gates pass.
**Gates (from implementation plan)**:
- `aead_transport_stage1_verified_nack_and_cum_ack`
- `aead_transport_retransmit_exact_bytes_and_sequence_floor`
- `aead_transport_sack_sentinel_and_retirement_arithmetic`
- `aead_transport_standalone_ack_metadata_no_loop`
- `aead_transport_duplicate_valid_frame_refreshes_ack_without_redispatch`
- `aead_transport_retained_byte_and_sequence_backpressure`
- `aead_transport_rekey_drains_client_and_server_bulk_directions`
- `aead_transport_rekey_cancel_valid_in_either_direction_before_cutover`
- `aead_transport_rekey_marker_cancel_crossing_fails_closed`
- `aead_transport_rekey_never_resumes_cutover_generation`
- `aead_transport_tlv_overhead_never_exceeds_msize`
**Plans**: Complete on `aead/integration` 2026-12-23: P1.1-P1.10 integrated (`fc887b83`, `c0abdb58`, `da169c6f`, `960a9e33`, `a7d7def2`, `116c853d`); 11/11 P1 gates green on host with default + scalar crypto backends; feature bits implemented but default-disabled behind explicit mount/server policy (`IMPLEMENTED_FEATURES = 0`); owner `port/src` diff approval/main landing pending; q35 venue evidence outstanding.

#### Phase 23: P2 - BulkPage Multipath Scheduling and Failover
**Goal**: Stripe independent BulkPage streams/RPCs over multiple authenticated datagram routes and retransmit at most one outstanding frame per stream onto a healthy alternate route.
**Depends on**: Phase 22 (P1)
**Requirements**: AEAD-03
**Success Criteria** (what must be TRUE):
  1. Two-route fault-injection and relevant multi-VM tests pass twice; Metadata and TCP behavior are unchanged (`aead_transport_multipath_striping_and_route_failover`, `aead_transport_multipath_one_outstanding_per_stream`, `aead_transport_route_failover_replays_identical_inner_packet`, `aead_transport_path_epoch_changes_only_on_rekey`, `aead_transport_multipath_respects_global_replay_and_byte_windows`).
  2. `path_epoch_le` changes only on rekey; route failover uses a separate local `route_epoch`, and `FEAT_MULTIPATH` enables only after P1 failover and replay tests pass.
**Gates (from implementation plan)**:
- `aead_transport_multipath_striping_and_route_failover`
- `aead_transport_multipath_one_outstanding_per_stream`
- `aead_transport_route_failover_replays_identical_inner_packet`
- `aead_transport_path_epoch_changes_only_on_rekey`
- `aead_transport_multipath_respects_global_replay_and_byte_windows`
**Plans**: Complete on `aead/integration` 2026-12-23: P2.1-P2.7 integrated (`478198ac`, `234c4aa7`, `dbad09d6`, `c4286256`, `2c664f1c`); 5/5 P2 gates plus integration/unit pins green on host with default + scalar crypto backends; `FEAT_MULTIPATH` implemented but default-disabled behind explicit mount/server policy (`IMPLEMENTED_FEATURES = 0`); owner `port/src` diff approval/main landing pending; q35 venue evidence outstanding.

#### Phase 24: P3 - RAS Callbacks and Binary Producers
**Goal**: Deliver proactive, typed RAS events over Control without touching lease state, and expose bounded binary telemetry through the Phase 19 `OBIN-01` architecture.
**Depends on**: Phase 21 (P0); Phase 19 `OBIN-01` interfaces landed first or the required minimal open-time subset explicitly pulled into P3
**Requirements**: AEAD-04
**Success Criteria** (what must be TRUE):
  1. Simulated and available hardware events arrive asynchronously, no lease state changes, malformed/truncated binary reads fail cleanly, and ASCII behavior is unchanged (`aead_control_proactive_fault_callback_delivers_ras`, `aead_control_ras_ack_correlation_never_mutates_lease`, `aead_control_ras_duplicate_ack_without_reenqueue`, `aead_control_ras_ring_overflow_accounting`, `aead_control_concurrent_producers_preserve_sequence_write_order`, `aead_obinary_ras_and_proc_reject_unaligned_or_truncated_reads`).
  2. `FEAT_RAS_CALLBACKS` is negotiated as a session-wide all-kind subscription; RAS events use dedicated callback dispatch and never call the lease broker.
**Gates (from implementation plan)**:
- `aead_control_proactive_fault_callback_delivers_ras`
- `aead_control_ras_ack_correlation_never_mutates_lease`
- `aead_control_ras_duplicate_ack_without_reenqueue`
- `aead_control_ras_ring_overflow_accounting`
- `aead_control_concurrent_producers_preserve_sequence_write_order`
- `aead_obinary_ras_and_proc_reject_unaligned_or_truncated_reads`
**Plans**: Complete on `aead/integration` 2026-12-23: P3.1-P3.7 integrated (`f4e580f1`, `99a5049d`, `69eae67c`, `9bab4624`, `3e8d91a7`, `b22b308e`); 6/6 P3 gates green on host with default + scalar crypto backends; `FEAT_RAS_CALLBACKS` implemented but default-disabled behind explicit mount/server policy (`IMPLEMENTED_FEATURES = 0`); owner `port/src` diff approval/main landing pending; q35 venue evidence outstanding.
#### Phase 25: P4A - Pager Integrity Manifests and Recovery
**Goal**: Verify the exact materialized 4 KiB page against an authority-bound digest and recover from post-ingress corruption outside trap context.
**Depends on**: Phase 21 (P0), Phase 22 (P1)
**Requirements**: AEAD-05
**Success Criteria** (what must be TRUE):
  1. Corruption is never committed, recovery performs no trap-context RPC, unmanifested pager staging follows mount policy, and migration/sparse/LZ4 behavior is unchanged (`aead_pager_catches_post_ingress_dram_bit_flip`, `aead_pager_manifest_rejects_wrong_identity_index_or_valid_len`, `aead_pager_short_tail_digest_covers_canonical_zero_suffix`, `aead_pager_worker_refetch_runs_outside_trap_context`, `aead_pager_corrupted_ticket_cannot_retry_unchanged`, `aead_pager_retiring_generation_mismatch_fails_closed`, `aead_pager_manifest_overhead_never_exceeds_msize`).
  2. `FEAT_PAGE_MANIFEST` and `EXT_PAGE_MANIFEST` are implemented only when this phase lands; no unmanifested page is lazily staged under a mount requiring manifest integrity.
**Gates (from implementation plan)**:
- `aead_pager_catches_post_ingress_dram_bit_flip`
- `aead_pager_manifest_rejects_wrong_identity_index_or_valid_len`
- `aead_pager_short_tail_digest_covers_canonical_zero_suffix`
- `aead_pager_worker_refetch_runs_outside_trap_context`
- `aead_pager_corrupted_ticket_cannot_retry_unchanged`
- `aead_pager_retiring_generation_mismatch_fails_closed`
- `aead_pager_manifest_overhead_never_exceeds_msize`
**Plans**: Complete on `aead/integration` 2026-12-23: P4A.1-P4A.9 integrated (`a48b6644`, `ec6b7d7d`, `7b023f97`, `bdf3f20f`, `e954bf35`, `73b5ee5d`, `2c664f1c`); 7/7 P4A gates plus scope pin green on host with default + scalar crypto backends; `FEAT_PAGE_MANIFEST` implemented but default-disabled behind explicit mount/server policy (`IMPLEMENTED_FEATURES = 0`); mount-specific `PageRefetcher` registration remains policy integration and architecture recovery fails closed with `MemoryIntegrityMismatch` when no provider is installed; owner `port/src` diff approval/main landing pending; q35 venue evidence outstanding.

#### Phase 26: P4B - NUMA-Local Allocation
**Goal**: Add firmware-derived memory domains and local-first consumer-frame allocation without changing correctness or claiming locality for in-place pages.
**Depends on**: Phase 21 (P0); no wire feature depends on P4B
**Requirements**: AEAD-06
**Success Criteria** (what must be TRUE):
  1. Simulated and available firmware-topology tests pass twice, single-domain behavior is unchanged, and no local-memory shortage causes premature failure while remote memory is available (`numa_local_allocation_and_remote_fallback`, `numa_free_returns_to_origin_domain`, `numa_pin_highwater_eviction_and_zeroing_preserved`, `numa_superpage_never_spans_domains`, `numa_out_of_place_fault_frame_is_fault_local`, `numa_single_domain_fallback_is_unchanged`).
  2. NUMA has no wire-negotiation bit; in-place pages remain at staging placement and outside the fault-local guarantee.
**Gates (from implementation plan)**:
- `numa_local_allocation_and_remote_fallback`
- `numa_free_returns_to_origin_domain`
- `numa_pin_highwater_eviction_and_zeroing_preserved`
- `numa_superpage_never_spans_domains`
- `numa_out_of_place_fault_frame_is_fault_local`
- `numa_single_domain_fallback_is_unchanged`
**Plans**: Complete on `aead/integration` 2026-12-23: P4B.1-P4B.6 integrated (`99d547db`, `9d6bcd73`, `b22b308e`); 6/6 P4B gates green on host with default + scalar crypto backends; local optimization with no wire feature bit; owner `port/src` diff approval/main landing pending; q35 venue evidence outstanding.

#### Phase 27: P5A - Lease Correctness and Durable Sync
**Goal**: Establish real exclusive-write grants/revocation, complete dirty tracking, generation-fenced writes, and the four-tier durability contract before introducing asynchronous local completion.
**Depends on**: Phase 21 (P0), Phase 22 (P1), Phase 24 (P3)
**Requirements**: AEAD-07
**Success Criteria** (what must be TRUE):
  1. Synchronous writes still work, exclusive grants/revokes are real, stale generations are rejected, and `Rsync` cannot complete before the VFS durability hook succeeds (`aead_lease_exclusive_grant_and_revoke_roundtrip`, `aead_lease_ack_validates_tag_kind_qid_generation_and_status`, `aead_lease_fenced_write_rejects_stale_client_or_generation`, `aead_tsync_success_means_exportvfs_durable_commit`, `aead_lease_revoke_timeout_never_emits_false_success`).
  2. `EXT_LEASE_FENCE` bit 7 and the future sync opcodes land only in this phase; old peers fail closed on unknown mandatory bit 7.
**Gates (from implementation plan)**:
- `aead_lease_exclusive_grant_and_revoke_roundtrip`
- `aead_lease_ack_validates_tag_kind_qid_generation_and_status`
- `aead_lease_fenced_write_rejects_stale_client_or_generation`
- `aead_tsync_success_means_exportvfs_durable_commit`
- `aead_lease_revoke_timeout_never_emits_false_success`
**Plans**: Complete on `aead/integration` 2026-12-23: P5A.1-P5A.7 integrated (`ce347b5d`, `da90bd06`, `b8fa51d6`, `3eb78d00`, `609768d4`, `2c664f1c`); 5/5 P5A gates green on host with default + scalar crypto backends; `FEAT_BURST_FENCED_WRITES` implemented but default-disabled behind explicit mount/server policy (`IMPLEMENTED_FEATURES = 0`); synchronous writes remain legacy/synchronous and the P5B NVMe burst journal/asynchronous local completion is not implemented; owner `port/src` diff approval/main landing pending; q35 venue evidence outstanding.

#### Phase 28: P5B - NVMe Burst Journal and Asynchronous Drain
**Goal**: Complete eligible writes after persistent local journal commit, drain asynchronously, and preserve coherence, recovery, and durability under revocation and crashes.
**Depends on**: Phase 27 (P5A)
**Requirements**: AEAD-08
**Success Criteria** (what must be TRUE):
  1. Every locally acknowledged record is remotely durable, recoverable, or explicitly quarantined after every tested failure; no stale write reaches a newer owner and no false revoke/close/sync success is emitted (`aead_lease_burst_buffer_flushes_before_revoke_ack`, `aead_burst_rwrite_waits_for_persistent_local_commit`, `aead_burst_stale_generation_never_overwrites_new_owner`, `aead_burst_revoke_timeout_quarantines_without_false_ack`, `aead_burst_crash_recovers_or_quarantines_every_committed_record`, `aead_burst_overlapping_writes_preserve_order`, `aead_burst_sync_close_and_ras_surface_sticky_errors`, `aead_burst_capacity_and_backpressure_are_bounded`).
  2. `FEAT_BURST_FENCED_WRITES` bit 5 and `MNT_BURST_BUFFER` semantics land only when this phase's dependencies and gates pass.
**Gates (from implementation plan)**:
- `aead_lease_burst_buffer_flushes_before_revoke_ack`
- `aead_burst_rwrite_waits_for_persistent_local_commit`
- `aead_burst_stale_generation_never_overwrites_new_owner`
- `aead_burst_revoke_timeout_quarantines_without_false_ack`
- `aead_burst_crash_recovers_or_quarantines_every_committed_record`
- `aead_burst_overlapping_writes_preserve_order`
- `aead_burst_sync_close_and_ras_surface_sticky_errors`
- `aead_burst_capacity_and_backpressure_are_bounded`
**Plans**: Planned (not yet decomposed; see implementation plan §11).

#### Phase 29: P6A - Rank-Private Checkpoint Sharding
**Goal**: Distribute independent rank segments deterministically across union targets without pretending to reconstruct a shared file.
**Depends on**: Phase 28 (P5B) for checkpoint durability semantics; basic union routing may be prototyped after Phase 21 (P0) but must not land before final dependency review
**Requirements**: AEAD-09
**Success Criteria** (what must be TRUE):
  1. Deterministic rank/run/layer selection, rank isolation, degraded-target errors, compound mutation count, and read-back of every rank segment are gated (`aead_checkpoint_rank_private_shard_mapping`, `aead_checkpoint_create_then_stream_preserves_compound_contract`, `aead_checkpoint_never_merges_same_name_file_contents`, `aead_checkpoint_degraded_selected_layer_fails_cleanly`).
  2. Rank-private sharding makes no shared-file claim; P6B remains future work requiring a separately locked manifest specification.
**Gates (from implementation plan)**:
- `aead_checkpoint_rank_private_shard_mapping`
- `aead_checkpoint_create_then_stream_preserves_compound_contract`
- `aead_checkpoint_never_merges_same_name_file_contents`
- `aead_checkpoint_degraded_selected_layer_fails_cleanly`
**Plans**: Planned (not yet decomposed; see implementation plan §12).

#### Phase 30: P6C - I/O Forwarding Aggregation
**Goal**: Add bounded upstream forwarding proxies without weakening identity, ordering, or durability.
**Depends on**: Phase 28 (P5B)
**Requirements**: AEAD-10
**Success Criteria** (what must be TRUE):
  1. Queue bounds, per-user isolation, overlap ordering, upstream failure, proxy restart, stale generation rejection, and end-to-end sync durability are gated (`aead_forwarding_preserves_principal_and_overlap_order`, `aead_forwarding_queue_and_backpressure_are_bounded`, `aead_forwarding_tsync_waits_for_upstream_durable_commit`, `aead_forwarding_stale_generation_is_rejected`, `aead_forwarding_failure_never_returns_false_success`).
  2. `Tsync` drains the proxy queue and completes only after upstream Durable Commit; proxy failures produce sticky errors rather than false success.
**Gates (from implementation plan)**:
- `aead_forwarding_preserves_principal_and_overlap_order`
- `aead_forwarding_queue_and_backpressure_are_bounded`
- `aead_forwarding_tsync_waits_for_upstream_durable_commit`
- `aead_forwarding_stale_generation_is_rejected`
- `aead_forwarding_failure_never_returns_false_success`
**Plans**: Planned (not yet decomposed; see implementation plan §14).

#### P6B - Future Shared-File Reconstruction (Not Planned; Separately Locked Manifest Required)
P6B is intentionally not implementation-ready and has no GSD phase number or requirement ID. Before it is planned, a separate manifest specification must be locked covering logical-to-physical byte-range mapping, manifest versioning/authority/crash consistency/snapshot semantics, concurrent rank completion and publication, read assembly/short reads/holes/degraded shards, lease/generation and burst-buffer interaction, and recovery from partially published checkpoints. Roaring `(parent_qid, name)` filters or deterministic union hashing are not substitutes for that manifest.

### Parallel Tracks (Decoupled — May Execute Concurrently With Core Kernel Phases)

These tracks build on already-landed Phase 6 Wave 1 primitives (`crypto/src/{lane,noise_ik,cert}.rs`, `port/src/chan/`, `sys/src/libstd_r9/examples/{factotum,domctl,r9-9p}/`, `sys/src/lib/r9-nixcfg/`) and live in standalone host/userland workspaces (`tools/r9term/`, `sys/src/libstd_r9/examples/{domctl,enrollsrv,cpusrv,roadssrv}/`, `sys/src/lib/r9-rbac/`). They do **not** block and are **not** blocked by Phases 6 Waves 2–4, 7, 8, or 10–12 (except where a specific storage or GUI integration point is noted).

#### Track M: Mobile Terminal (`r9term` Android) & Mesh Enrollment *(PARALLEL — Ready Now)*
**Goal**: An Android terminal (`tools/r9term/`) enrolls into a `9P2000.aead` domain via camera QR (`R9QR1` / `EnrollBundle`), authenticates with 1-RTT `Noise_IKpsk2` + delegated `MeshCert` chain verification, performs single-socket `r9cpu` reverse-mount, and exports `/dev/draw` (`wgpu`), 3-button touch chords (`/dev/mouse`), audio, clipboard, and SAF storage to remote `cpu` nodes.
**Parallelism & Dependencies**:
- **Android client (`tools/r9term/` — `r9term-proto`, `r9term-draw`, `r9term-vfs`, `r9term-android-ffi`, Compose UI):** **Can execute in parallel immediately** (unblocked by Phase 6 Wave 1's landed `crypto/` + multi-lane `9P2000.aead` wire).
- **Delegated chain verification (`crypto/src/cert.rs` `verify_chain` + `InlineAuthorityDir`) & `domctl invite` QR (`examples/domctl`):** **Can execute in parallel immediately** (`06-04` and `06-05` are already landed).
- **Server daemons (`examples/enrollsrv`, `examples/cpusrv`):** **Can execute in parallel** with Phases 6 Waves 2–4, 7–8, and 10–12 once Phase 6 Wave 1's certified `Noise_IKpsk2` `#m`/`exportfs` path (`06-08`) is closed.
**Specifications (`docs/`):**
- [ ] `docs/r9term-android-plan.md` — `tools/r9term/` workspace, Camera2 QR scanner, `KeystoreFactotum`, Android SAF/audio/sensor VFS
- [ ] `docs/cert-verify-chain-design.md` — Recursive `MeshCert::verify_chain`, group-mask attenuation, `InlineAuthorityDir`, ancestral CRL checks
- [ ] `docs/domctl-qr-invite-design.md` — `domctl invite` (`--qr-utf8` & `--qr-draw`) zero-dep ISO/IEC 18004 QR encoder (`examples/domctl/`)
- [ ] `docs/enrollsrv-claim-responder-design.md` — `enrollsrv` claim responder, one-time ticket redemption, `PENDING_POP` → `ACTIVE` Proof-of-Possession daemon (`examples/enrollsrv/`)
- [ ] `docs/r9term-handshake-r9cpu-design.md` — 3-phase `r9cpu` single-socket role-inversion handshake (`r9term-proto/src/handshake.rs`)
- [ ] `docs/cpusrv-r9cpu-daemon-design.md` — Server-side `cpusrv` reverse-mount session daemon over `#|` + `RFNOLEGACY` (`examples/cpusrv/`)
- [ ] `docs/r9term-devdraw-wgpu-design.md` — `/dev/draw` binary opcode rasterizer + `wgpu` Android dirty-rect presenter
- [ ] `docs/r9term-chord-design.md` — Multi-touch/stylus/chord-bar to Plan 9 49-byte `/dev/mouse` state machine
**Plans**: `main` carries the Rust-side slices (merged 2026-12-11 from `track-m/mesh-enrollment`): `crypto/src/cert.rs` `MeshCert::verify_chain` + `InlineAuthorityDir` + the 184-byte delegated authority record + chained CRL verification; `domctl invite` with `R9QR1` ticket/offline builders, the zero-dependency ISO/IEC 18004 ECC-M encoder (versions 1–20, validated by an independent decoder), the UTF-8 half-block renderer and `--sign-ed25519` authority issuance; `enrollsrv`'s claim/POP core (80-byte claim, 500/532-byte `R9EB1`, atomic ticket redemption, persistent serial partition, `PENDING_POP` → `ACTIVE`, signed-CRL reaping) and its synthetic `claim`/`pop` 9P namespace; `tools/r9term/` (`r9term-proto` QR parse + R9EB1 chain verification + host-loopback Noise bootstrap and reverse cutover + prefix-atomic Tcompound framing, `r9term-draw` chord machine + `/dev/draw` opcode interpreter + dirty-rect coalescer, `r9term-vfs` `/mnt/term` 9P handler + input hub + SAF/PlatformHost boundary, `r9term-android-ffi` Camera2 luma QR decode with a domctl→rqrr round-trip gate); and `cpusrv` (plain 9P responder bootstrap, `/mnt/cpu` clone/ctl/status/note state and 9P handler, generation-1 cutover and ancestral revocation, isolated child script). Remaining: the Android Kotlin shell/Keystore/Camera2/Compose app, the sealed `9P2000.aead` mux and `cpusrv` `#|` bridge, the wgpu presenter and `r9-draw`-backed `domctl --qr-draw`, and full device backends for audio/camera/SAF.

#### Track R: Sovereign RBAC / Stacked ACLs & `roads` Federated Identity Fabric *(PARALLEL — Ready Now)*
**Goal**: Decouple dynamic role/subtree authorization (`R9RBAC01` compiled losslessly from `/cfg/r9/rbac.nix` via `domctl rbac` + `QTLEASED` fleet push) from static `MeshCert`s, and enable polycentric internet/consortium federation (`roads` TLDs + `roadssrv` RFC 9591 FROST $k$-of-$n$ co-signed arbitrator with flat leaf issuance and pairwise unlinkable sub-certs).
**Parallelism & Dependencies**:
- **`r9-rbac` + `domctl rbac` (`sys/src/lib/r9-rbac/`, `sys/src/libstd_r9/examples/domctl/`):** **Can execute in parallel immediately** (`r9-nixcfg` at `sys/src/lib/r9-nixcfg/` and `domctl` at `examples/domctl/` are already landed); Fossil/VFS storage enforcement hooks wire into Phase 13 (`PERM-*`), and live `QTLEASED` policy push rides Phase 6 Wave 2 (`06-10`).
- **`roads` & `roadssrv` (`sys/src/libstd_r9/examples/roadssrv/`):** **Can execute in parallel** with Phases 7–12 and 14 once `r9-rbac` and `enrollsrv`'s `R9EB1` / `PopProofRecord` contract are defined.
**Specifications (`docs/`):**
- [x] `docs/r9-rbac-stacked-acl-spec.md` — `R9-RBAC-01` sovereign RBAC, stacked DAG inheritance, 16-bit subtree ACLs, zero-reconnect demotion (landed in `sys/src/lib/r9-rbac/`)
- [x] `docs/r9-domctl-rbac-design.md` — `R9-DOMCTL-RBAC-01` lossless `rnix`/`rowan` CST mutator, Kahn DAG compiler, `R9RBAC01` serializer (`examples/domctl/`) (landed with seven host gates)
- [ ] `docs/r9-roads-federated-identity-spec.md` — `R9-ROADS-01` polycentric `roads` federation, Tier 0/1/2 capability amplification, flat leaf invariant
- [ ] `docs/r9-roadssrv-daemon-design.md` — `R9-ROADSSRV-01` `roadssrv` RFC 9591 FROST $k$-of-$n$ co-signed arbitrator, anti-squatting `PENDING_POP`, pairwise vault (`examples/roadssrv/`)

## Progress

**Execution Order:**
Phases execute in numeric order: 1 → 2 → 3 → … → 16 (decimal insertions, if any, run between their surrounding integers)

| Phase | Milestone | Plans Complete | Status | Completed |
|-------|-----------|----------------|--------|-----------|
| 1. Stage P0 - Cross-Build Harness | v3.0 | 34/34 | Complete | 2026-11-23 |
| 2. Guide Phase 0 - Design Lock and rfork Flag Reservation | v3.0 | 6/6 | Complete | 2026-11-24 |
| 3. Guide Phase 1 - crypto/ and ds/ Foundations | v3.0 | 13/13 | Complete | 2026-11-24 |
| 4. Guide Phase 2 - 9P2000.aead Transport and FidTable | v3.0 | 25/25 | Complete | 2026-11-25 |
| 5. Guide Phase 3 - Early SMP, Course Correction and Memory Pools | v3.1 | 27/27 | Complete (Owner Stop 4 cleared 2026-12-01; all 28 reqs ticked) | 2026-12-01 |
| 6. Guide Phase 4 - Distributed 9P Extensions and Service Discovery | v3.1 | 13/14 | In progress (`06-01`..`06-07` & `06-09`..`06-14` complete on `main`, including `06-13` live discovery `80159e1f` & `06-14` `BulkPage` pager `adbc593f`/`4f98b7b1`; `DIST-01..14,16` ticked; `06-08` certified `x86_64` `DIST-15` Part B leg open) | - |
| 7. Guide Phase 5 - Process Lifecycle, Stack-Safe Notes and riscv64 Sync | v3.1 | 1/TBD | In progress (`PROC-04` stack-safe notes complete & ticked; `riscv64` `RV-01`/`RV-02` remaining) | - |
| 8. SMP Scale-Out and Deferred Verification | v3.2 | 0/TBD | In progress (`#c/sysstat` `SMP-14` landed `c6e6a13d`, WINDOWS `#24`/`#26` closed, KVM `-smp 1/2/4` 100% clean; `-smp 8` stall & `SMP-05` arm64 HVF marathon series remaining) | - |
| 9. Milestone STD - libstd_r9 Native Standard Library | v3.2 | 20/20 | Complete (`09-01`..`09-19` & `09-05b` done; `09-14` aarch64 std + gates + suite green HVF & TCG, pushed `6b08a144`; `09-15` closing records, `UNSAFE-AUDIT.md` reconciliation & `09-OWNER-STOP.md` complete 2026-12-10; `STD-01`..`STD-07` & `STD-K01`..`STD-K06` all ticked; `USER-05` was left to Phase 6 and was ticked there by plan 06-02 on 2026-12-10) | 2026-12-10 |
| 17. Memory Reclaim — Eviction, Swap and Large Pages | v3.2 | 3/3 | Complete (17-01, 17-02 done 2026-12-02, 17-03 done & pushed 2026-12-03/04 through `a137ec8`; Tier-2 authenticated swap `MEM-25` merged `8d2fe105`; CI green) | 2026-12-04 |
| 10. Stage P1 - Track P Kernel Devices | v3.3 | Complete | Complete on `main` (`#c #d #e #s #| #I #p` safe Rust parity merged; `KDEV-01..05` ticked; `retire-check --strict` 5/5 PASS) | 2026-12-12 |
| 11. Stage P2 - Track P Base CLI | v3.3 | 15/15 | Complete on `main` (`CLI-01..07` ticked; 70/70 manifest swaps; `x86_64` golden gate re-run on Linux venue) | 2026-12-12 |
| 12. Stage P3 - Track P Complex Userland | v3.3 | Complete | Complete on `main` (Waves U1–U6 & Manifest Swaps Waves 1–3 landed at `5ec783d0`, `0` `HARVEY_REMAINING`; `USER-01..03`, `USER-05`, `USER-06` ticked; `q35` golden gate on Linux venue) | 2026-12-14 |
| 13. Guide Phase 6 - Storage Engine and Cluster Permission Suites | v3.4 | 9/9 | In progress (13-01..13-09 merged on `main`; `STOR-01..08,14` ticked; in-process `perm-suites` 14/14 PASS; minimega `PERM-01..05`, `STOR-10`/`13` kernel halves & manual-only 300 TiB gate `STOR-09/11/12` pending) | - |
| 14. Guide Phase 7 - Graphics (#G Venus and draw(3) Host Blit) | v3.4 | 1/TBD | In progress (`14-01` live wiring merged `c7b64c77`, Cocoa desktop `bd7d0f54`/`ad074146`; `GFX-01..04` ticked; `GFX-05` Venus 3D triangle & `q35` live leg pending) | - |
| 15. Guide Phase 8 - Self-Hosting Toolchain | v4.0 | 2/6 reqs | In progress (`SELF-03` `vendor/apex/` `36370f26`+`39b8adf1` & `SELF-05` carried bootstrap gate `600d6d0c` ticked; native `rustc`/`rust-lld`/Clang self-hosting `SELF-01/02/04/06` remaining) | - |
| 16. Final - Harvey Retirement | v4.0 | 1/1 | Complete in-repo (`16-01` cutover landed; `RETIRE-01..04` ticked; `retire-check --strict` 5/5 PASS; `RETIRE-05` external GitHub archive of `requaos/harvey` is owner action) | 2026-12-14 |
| 18. Post-Retirement Codebase Audit, Dead-Code Pruning and Comment Cleanup | v4.0 | 6/6 | Complete (all 5 waves `18-01`..`18-05` merged `ad074146..79513238`, 116 non-merge commits; `UNSAFE-AUDIT.md`/`HowItWorks.md`/`README.md`/`WINDOWS.md` & `graphify-out/` synced; `#28` & `#29` fixed in `8c748a77`/`38c8720b`; `#27` tracked in `WINDOWS.md`; `18-SUMMARY.md`) | 2026-12-15 |
| 19. Datacenter Discovery, `EXT_OBINARY` Producers and `telescope` Indexing | v4.1 | 0/TBD | Planned (`SITE-01`, `OBIN-01`, `TELE-01` promoted from v2 on 2026-12-15) | - |
| 20. Modern `rc` Shell, True-Color / Nerd Font Terminal and Native `starship.toml` Prompt Engine | v4.1 | 4/4 | Complete on `main` (`SHL-01`..`SHL-05`; `tools/nixcfg-parity` 100% PASS, `cargo xtask check`/`test-user` PASS, `audit_licenses.py` 512/512 PASS, `retire-check --strict` 5/5 PASS, `nix run .#boot-r9-smoke` PASS) | 2026-12-19 |
| 21. P0 - Common Protocol Foundations | v4.2 | P0.1-P0.11 complete | Complete on `aead/integration` 2026-12-23 (`AEAD-01`; 20 commits; P0 gates and full `cargo xtask test` green twice from clean worktrees; feature bits remain zero/disabled; owner diff approval/main landing pending) | 2026-12-23 (integration) |
| 22. P1 - Reliable Datagram BulkPage | v4.2 | P1.1-P1.10 complete | Complete on `aead/integration` 2026-12-23 (`AEAD-02`; commits `fc887b83`..`116c853d`; 11/11 P1 gates green on host default + scalar; feature bits default-disabled behind explicit policy; owner diff approval/main landing pending; q35 venue evidence outstanding) | 2026-12-23 (integration) |
| 23. P2 - BulkPage Multipath Scheduling and Failover | v4.2 | P2.1-P2.7 complete | Complete on `aead/integration` 2026-12-23 (`AEAD-03`; commits `478198ac`..`c4286256` plus `2c664f1c`; 5/5 P2 gates plus integration/unit pins green on host default + scalar; `FEAT_MULTIPATH` default-disabled behind explicit policy; owner diff approval/main landing pending; q35 venue evidence outstanding) | 2026-12-23 (integration) |
| 24. P3 - RAS Callbacks and Binary Producers | v4.2 | P3.1-P3.7 complete | Complete on `aead/integration` 2026-12-23 (`AEAD-04`; commits `f4e580f1`..`3e8d91a7` plus `b22b308e`; 6/6 P3 gates green on host default + scalar; RAS feature bit default-disabled behind explicit policy; owner diff approval/main landing pending; q35 venue evidence outstanding) | 2026-12-23 (integration) |
| 25. P4A - Pager Integrity Manifests and Recovery | v4.2 | P4A.1-P4A.9 complete | Complete on `aead/integration` 2026-12-23 (`AEAD-05`; commits `a48b6644`, `ec6b7d7d`..`73b5ee5d`, `bdf3f20f`, `2c664f1c`; 7/7 P4A gates plus scope pin green on host default + scalar; `FEAT_PAGE_MANIFEST` default-disabled behind explicit policy; mount-specific `PageRefetcher` registration remains policy integration; owner diff approval/main landing pending; q35 venue evidence outstanding) | 2026-12-23 (integration) |
| 26. P4B - NUMA-Local Allocation | v4.2 | P4B.1-P4B.6 complete | Complete on `aead/integration` 2026-12-23 (`AEAD-06`; commits `99d547db`..`9d6bcd73` plus `b22b308e`; 6/6 P4B gates green on host default + scalar; local optimization, no wire feature bit; owner diff approval/main landing pending; q35 venue evidence outstanding) | 2026-12-23 (integration) |
| 27. P5A - Lease Correctness and Durable Sync | v4.2 | P5A.1-P5A.7 complete | Complete on `aead/integration` 2026-12-23 (`AEAD-07`; commits `ce347b5d`..`609768d4` incl. `3eb78d00`/`b8fa51d6`, plus `2c664f1c`; 5/5 P5A gates green on host default + scalar; `FEAT_BURST_FENCED_WRITES` default-disabled behind explicit policy; P5B journal/asynchronous completion not implemented; owner diff approval/main landing pending; q35 venue evidence outstanding) | 2026-12-23 (integration) |
| 28. P5B - NVMe Burst Journal and Asynchronous Drain | v4.2 | 0/TBD | Planned (`AEAD-08`) | - |
| 29. P6A - Rank-Private Checkpoint Sharding | v4.2 | 0/TBD | Planned (`AEAD-09`) | - |
| 30. P6C - I/O Forwarding Aggregation | v4.2 | 0/TBD | Planned (`AEAD-10`) | - |
| P6B. Future Shared-File Reconstruction | v4.2 (future) | - | Future work; requires a separately locked manifest specification; no GSD phase or requirement ID yet | - |
| Track M. Mobile Terminal (`r9term` Android) & Mesh Enrollment | Parallel | 7/TBD | Merged to `main` 2026-12-11 (`track-m/mesh-enrollment`): `cert::verify_chain`, `domctl invite`, `enrollsrv`, `r9term-{proto,draw,vfs,android-ffi}` host cores, `cpusrv` bootstrap/clone core; Android UI, sealed mux, `#|` bridge and wgpu/r9-draw presenters remain | - |
| Track R. Sovereign RBAC / Stacked ACLs & `roads` Federation | Parallel | 0/TBD | In progress (`r9-rbac`, `domctl rbac`, `r9-roads` provider/CRL verifier and `roadssrv` wire/PENDING_POP/pairwise/CRL/single-operator core landed 2026-12-11; FROST, 9P VFS and `exportfs` integration next; Fossil enforcement wires into Phase 13) | - |
