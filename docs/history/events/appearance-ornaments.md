# Appearance and ornaments: full-scene rendering, rounded geometry, and living windows

> **Status:** Partial; host implementation and selected x86_64 live appearance evidence exist, while symmetric ornament QEMU and physical display gates remain open.
> **Planning and execution:** 2026-12-23 to 2026-12-26.
> **Milestone boundary:** full-scene production pipeline, appearance configuration, and living ornament host program.
> **Verified against:** the full-scene verification ledger, appearance execution record, and ornament verification ledger through `66c7b7db`/`a9f4f8b8`.

## Driving plan and event boundary

The desktop rendering work replaced damage-only presentation with a complete retained scene, then added rounded/beveled appearance and four living ornament generators. The key invariant is one coherent current frame: Layout → Prepaint → Paint, shared atlas identity, back-to-front clipping, one presentation, and no stale or double flips. Ornaments remain outside window interiors and input hitboxes.

## Execution and actual outcome

- Built the full-scene production path: complete software uploads, VOP2 complete copies, full-frame present queues, shared atlas, backend-tagged presentation identity, revision invalidation, bounded scheduling, and fail-closed Mali display.
- Added occlusion/sweep/resize/cursor/text/GUI stress and host p50/p95/p99 metrics. A follow-up, then-unmerged non-OPi consolidation made every presentation a full-frame replacement; the dirty rectangle became only a scheduling/diagnostic hint.
- Added appearance geometry: window/menu/scrollbar radii, bevels, item gaps/insets, `menuItemBg`, shared `MenuLayout`, rounded hit testing and V3D conservative text clipping. Classic radius-zero pixels and old config fixtures remained byte-identical.
- Passed `RIO-APPEARANCE-PASS` three times on x86_64 KVM, including modern flat/3D pills, corner-drag behavior, rollback to classic pixels, and unchanged rio PID set. Prebuilt generations avoided a pre-existing devmnt contention defect without weakening assertions.
- Implemented moss, pillars, serifs, and filigree with deterministic growth, maturity, deadlines, bounded grids/quads, resource shedding, and fixed diagnostics. Production CPU/V3D/Mali scenes place ornament quads after shadow and before border/body.
- Added live activation, scheduler multiplexing, resize/seat/fallback invalidation, full-frame fresh-oracle equality, sustained-load metrics, and symmetric ornament gate wiring (`a9f4f8b8`). Actual ornament QEMU runs were not executed in the macOS venue.

The ornament stress record includes 1,314 tick samples (p50 5.8 µs, p95 12.2 µs, p99 36.3 µs), 833 complete CPU frames (p50 860.8 µs), and deterministic global-overflow shedding. These are host debug measurements, not FPS or physical-refresh claims.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Full-scene/oracle pixels, geometry, lifecycle, scheduler, resource bounds, stress and native cross-builds | Host mocks do not prove physical display, vsync, tearing, or hardware performance. |
| QEMU x86_64 | Three live appearance passes on KVM; full-scene host/oracle evidence and gate registration | The symmetric-ornament QEMU gate was wired but not run; no symmetric ornament capture is claimed. |
| QEMU aarch64 | Native builds and selected full-scene QEMU evidence | No living-ornament live gate run in the macOS venue. |
| Minimega | None | No fleet display scenario. |
| Physical | None | Orange Pi VOP2, Mali, V3D, HDMI, release and physical pixel gates remain pending/scope-pending. |
| Integration | Full-scene pipeline, appearance commits, ornament `66c7b7db`, gate wiring `a9f4f8b8` | The ornament host implementation is complete only; physical display acceptance has not started. |

The appearance live evidence used the software presenter because V3D was unavailable. It also used `ram-ephemeral` NVRAM to avoid a pre-existing `/dev/sdC0` failure and host-prebuilt generations to avoid the devmnt contention panic. Those are explicit venue deviations, not silent changes to the appearance contract.

## Deferrals and superseding decisions

- The symmetric-ornament QEMU gate, full shaping/display scenarios, and all physical gates remain open. `boot-r9-ornaments-{x64,a64}` being registered is not evidence of execution.
- Production Mali remains unpublished/fail-closed. Raspberry Pi V3D is scope-pending and requires explicit owner approval; RK3588S has no V3D path.
- AFBC, backend-specific shader shortcuts, private presenters, damage-only uploads, and ornament hitboxes were not introduced. Full-scene presentation remains the contract.
- The original ornament execution document said “proposed; no implementation”; the later verification ledger supersedes it for host implementation while retaining the QEMU and physical status as pending.

## Current documentation

- [Rio appearance and window ornamentation](../../desktop/rio-appearance.md)
- [Desktop applications and r9term](../../desktop/applications-and-terminal.md)
- [Hardware platforms and composable drivers](../../architecture/hardware.md)
- [Current status and roadmap](../../reference/status-and-roadmap.md)

## Original records

- [Full-scene verification ledger](../../rio-gpui-full-scene/VERIFICATION.md)
- [Appearance execution record](../../rio-appearance-config/EXECUTION.md)
- [Ornament verification ledger](../../rio-living-window-ornaments/VERIFICATION.md)
- [Ornament execution matrix](../../rio-living-window-ornaments/EXECUTION.md)
- [Ornament reference](../../rio-living-window-ornaments/ornament-reference.md)
