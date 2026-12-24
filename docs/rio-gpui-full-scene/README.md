# rio + GPUI Full-Scene Rendering Implementation Guide

**Status:** implementation-ready guide; execution not started
**Date:** 2026-12-24
**Execution prompt:** [HANDOFF.md](HANDOFF.md)
**Workstream matrix:** [EXECUTION.md](EXECUTION.md)
**Evidence log:** [VERIFICATION.md](VERIFICATION.md)

## 1. Objective

Unify rio and `r9-gpui` around a correct full-scene rendering architecture:

```text
retained application state
  -> layout: compute complete geometry
  -> prepaint: text/atlas, clips, hitboxes, and complete primitive list
  -> paint: clear target, render complete scene, and flip complete target
```

Every scheduled frame must be complete. Damage is allowed only for scheduling, diagnostics, atlas updates, and resource management—not for partial scene painting, partial framebuffer upload, or partial scanout.

The first priority is correctness. Full-scene philosophy alone does not fix stale pixels, clipping errors, atlas mismatches, double presentation, or buffer-lifetime bugs.

## 2. Current state and why this work is necessary

### Good foundations to preserve

- V3D performs full-target clears and complete scene submission.
- Mali compiles the complete scene, although its production display backend is incomplete.
- `Scene`, `SceneBatcher`, specialized quads/shadows/sprites/underlines, and glyph atlas types are useful.
- Idle frames are skipped, and `CompositionTracker` can coalesce invalidations.
- V3D front/back targets, Mali target arrays, and swapchain/fence models provide a useful ownership base.
- Partial GUI readbacks and atlas updates are valid resource optimizations, not screen damage.

### Production problems to correct

1. `rio::desktop::serve` constructs the legacy damage-driven `Presenter`, which paints and shows individual damaged rectangles.
2. `SharedDisplay` uploads only dirty 64px tiles and does not reliably clear the frame or apply `Scene.background`.
3. Orange Pi VOP2 alternates front/back buffers while copying only the current dirty rectangle, so disjoint updates can resurrect stale pixels.
4. `RioScenePresenter` has the right high-level full-render gate but is only used in tests.
5. Venus family batching can violate back-to-front order.
6. `TextPainter` and GPU presenters own separate atlases; Venus drains atlas uploads without emitting pixel-upload commands.
7. `R9Window` can double-present native backends, and V3D can place a GPU virtual address in a field used as a Venus resource ID.
8. Software ignores most primitive clip rectangles, allowing occluded content to reappear.
9. `CompositionLayer.revision` depends on manual caller discipline, so content changes can be missed.
10. There is no unified vsync scheduler. `FRAME_MS = 16` only throttles GUI damage polling; V3D waits for GPU completion, not display vblank; Mali deferred mode handles target GPU fences, not display-release fences.
11. The production `MaliDisplayBackend` is not implemented/published, so native rio cannot use the Mali presentation path.

## 3. Target invariants

These invariants are mandatory for every backend and every frame:

1. **Complete scene:** layout and prepaint produce a complete visible primitive list for the current state.
2. **Complete target:** the renderer clears the entire selected target before drawing, or proves every pixel is overwritten by the complete render.
3. **Complete presentation:** one scheduled frame produces one complete render and one flip. Idle frames produce no render or flip.
4. **Ordered composition:** back-to-front primitive order is preserved across every backend.
5. **Correct clipping:** occlusion and primitive clips are honored by every backend.
6. **No partial scanout:** no `present_damage`, dirty-tile upload, per-rectangle `show`, or partial framebuffer copy is used to optimize a scheduled frame.
7. **Valid backend identity:** presentation identifiers and flip operations are backend-specific and never confused with Venus resource IDs.
8. **Valid atlas ownership:** text and presenter atlases are shared, and every pending atlas upload has real GPU upload commands and correct pixels.
9. **Safe buffer lifetime:** no target or shared atlas is overwritten while an earlier frame can still read it.
10. **Explicit scheduling:** state changes schedule frames; presentation occurs at the backend’s actual release/vsync contract, not the 16 ms GUI polling interval.
11. **Full-frame oracle equivalence:** every incremental scenario matches a from-scratch render of the same state, including pointer-only, resize, style, GUI, occlusion, and disjoint-update cases.

## 4. Target architecture

```text
WindowedDesktop / application state (retained)
        |
        v
Layout phase
  - complete window/menu/cursor geometry
  - complete stacking and clipping
        |
        v
Prepaint phase
  - text shaping and shared atlas updates
  - hitboxes and input metadata
  - complete back-to-front Scene
        |
        v
Paint phase
  - acquire target
  - clear full target with Scene.background
  - render all primitives in order
  - submit and complete
        |
        v
Presentation phase
  - flip full target at release/vsync
  - release target only after display release
```

`CompositionTracker` remains a scheduling aid. It never becomes a rendering API.

Backend-specific presentation should use an explicit result type rather than overloading `gpu_res_id`:

```text
Presentation::VenusResource(id)
Presentation::MaliSlot { slot, fence }
Presentation::V3dTarget { target, fence }
Presentation::SoftwareFrame { width, height }
```

`R9Window::present_frame` must not emit a second presentation after a native presenter has already flipped.

## 5. Phases

### P0 — Baseline, contract tests, and production wiring map

1. Add a full-frame oracle harness that can present the same state through every backend and compare every output pixel.
2. Pin the current production backend priority: V3D → Mali → CPU `/dev/draw`.
3. Add failing tests for:
   - alternating disjoint VOP2 damage;
   - software removed content and empty scenes;
   - `Scene.background` on every backend;
   - interleaved back-to-front primitives;
   - primitive clipping and occlusion;
   - shared text/presenter atlas identity and actual upload commands;
   - `R9Window` double presentation and identifier namespaces;
   - missed `CompositionLayer.revision` updates;
   - pending VOP2 flips and display-release ownership.
4. Record which tests are host mocks, device-packet oracles, and physical-hardware gates.

**Gate:** the baseline exposes each defect, and the production wiring map is explicit. No behavior is changed yet.

### P1 — CPU and VOP2 correctness first

1. Make software reconstruct a complete frame before upload:
   - clear or fully initialize every target pixel;
   - apply `Scene.background`;
   - honor every primitive clip;
   - preserve back-to-front order.
2. Replace dirty-tile upload with complete-frame upload for every scheduled frame.
3. Make VOP2 copy the complete frame into the selected back buffer on every flip. Do not use per-buffer damage history as an optimization.
4. Keep the existing VOP2 vblank atomic flip and release behavior.
5. Queue or await pending flips instead of surfacing `"flip still pending"` as an avoidable error.
6. Prove alternating disjoint updates never revert content.

**Gate:** CPU output matches the full-frame oracle for every scenario, including empty scenes, removed content, pointer-only updates, and alternating disjoint updates.

### P2 — Production full-scene presenter

1. Introduce a production `FullScenePresenter` based on `RioScenePresenter` semantics, or port those semantics into `Native.present`.
2. Remove the legacy damage-driven `Presenter` from production. Keep it only as explicitly labeled legacy/reference code if needed for comparison.
3. Make `Native.present` use the full-scene path for V3D, Mali, and CPU fallback.
4. Restrict `CompositionTracker` and `DamagePolicy` to scheduling and diagnostics.
5. Remove `present_damage`, per-rectangle `show`, and partial framebuffer copies from the GPUI path.
6. Make `FrameSubmission`/`FlipTarget` full-frame operations. If damage remains in an API for compatibility, force the full screen internally and never consume partial rectangles.
7. Ensure fallback and resize always force a complete repaint.

**Gate:** production uses the full-scene presenter, and no production path performs partial painting, upload, or scanout.

### P3 — Scene, atlas, and backend correctness

These tasks may proceed in parallel with P2 after P1, but integration must preserve the full-scene contract.

1. **Venus ordering:** replace family-reordering with stable back-to-front groups. Batch by z-layer and primitive family without changing visible order.
2. **Atlas ownership:** inject a shared atlas handle into `TextPainter` and every presenter. Do not maintain independent text/presenter atlases.
3. **Venus atlas uploads:** emit real upload commands for every pending `AtlasUpload` and verify pixels on the GPU.
4. **Backend identity:** replace the overloaded `gpu_res_id` presentation field with a backend-tagged result. Separate Venus `bind-gpu` from native Mali/V3D flips.
5. **Software clipping:** apply every primitive’s clip, not only monochrome-mask clips.
6. **Revision discipline:** fingerprint layer primitives or update revisions through setters so content changes cannot be missed by `CompositionTracker`.
7. **Mali display backend:** implement and publish the production `MaliDisplayBackend`, or keep Mali disabled with an explicit fail-closed reason. Do not claim Mali hardware success from test mocks.
8. **Atlas lifetime:** defer shared-atlas writes until earlier frames that reference the atlas can no longer read it.

**Gate:** ordered primitives, correct clips, shared atlas pixels, valid presentation identifiers, and no double presentation pass on every backend.

### P4 — Vsync, release ownership, and scheduling

1. Separate frame scheduling from presentation:
   - state changes request a frame;
   - completed full frames flip only at the backend’s release/vsync contract.
2. Keep `FRAME_MS = 16` only as a GUI damage poll interval, not as a render timer or vsync claim.
3. Preserve VOP2’s vblank atomic flip and release ordering.
4. Add display-release ownership for Mali; target GPU fences alone are insufficient.
5. Prevent single-buffer rendering from overwriting the active front buffer while it is being scanned out.
6. Queue or await pending flips instead of allowing input rate to produce avoidable presentation failures.
7. Integrate the swapchain model into the actual presenter rather than leaving it as a standalone model.
8. Bound frame coalescing and queue depth; do not let full-scene rendering create unbounded latency or memory growth.

**Gate:** no tearing, stale target reuse, pending-flip error, or unbounded queue occurs under sustained input and rendering pressure.

### P5 — Explicit layout/prepaint/paint pipeline

After correctness and presentation are stable:

1. Introduce an explicit frame API with `Layout`, `Prepaint`, and `Paint` phases.
2. Keep `WindowedDesktop` and application state retained while rebuilding the complete `Scene` for each scheduled frame.
3. Move complete geometry/stacking into `Layout`.
4. Move text shaping, shared-atlas updates, clip computation, and interactive hitboxes into `Prepaint`.
5. Move full-target clear, ordered rendering, submission, and presentation into `Paint`.
6. Do not require a third-party layout engine or CSS parser. A small native layout phase is acceptable; Taffy is optional, not a goal in itself.
7. Keep pointer-only base-scene caching only if the final target is still completely rendered and flipped.

**Gate:** every scheduled frame follows the same phase API, and no caller can accidentally bypass prepaint or paint.

### P6 — Hardening, performance, and documentation

1. Run sustained textured scenes with occlusion, sweep, resize, cursor, text, and GUI updates.
2. Measure full-scene CPU and GPU frame times, including p50/p95/p99, rather than relying on average throughput.
3. Use batching, atlas caching, and full-target ownership to meet the hardware’s practical refresh budget. Do not promise 120 FPS on every backend.
4. Test memory pressure, atlas eviction, pending flips, GPU reset, fallback, and recovery.
5. Run relevant host tests twice without accumulating worktrees.
6. Validate physical V3D and Orange Pi VOP2/Mali paths separately from mocks.
7. Update `HowItWorks.md`, `UNSAFE-AUDIT.md`, and `VERIFICATION.md` with actual behavior and evidence.

**Gate:** full-scene correctness and presentation invariants hold under sustained load, with measured performance and physical evidence.

## 6. Acceptance matrix

| Area | Required evidence |
|---|---|
| Production wiring | `Native.present` uses the full-scene presenter; legacy damage presenter is not selected |
| Complete frames | Every scheduled frame clears/renders/flips the complete target; idle frames do nothing |
| CPU fallback | Background, clipping, removed content, and complete upload match the oracle |
| VOP2 | Alternating disjoint updates never revert; vblank/release ordering remains correct |
| Ordering | Interleaved primitives remain back-to-front on every backend |
| Atlas | Shared ownership, real upload commands, correct GPU pixels, safe write lifetime |
| Presentation identity | No double flip and no V3D GPU VA passed as a Venus resource ID |
| Revision | Primitive changes invalidate reliably without manual revision omissions |
| Vsync | No tearing, pending-flip error, or active-front overwrite; bounded queues |
| Mali | Production display backend works or remains explicitly disabled; no mock-only success claim |
| Performance | p50/p95/p99 frame times and memory are recorded under sustained load |
| Hygiene | Relevant tests pass twice; completed worktrees are removed; no stale artifacts remain |

## 7. Workstream and verification strategy

Use three implementation workstreams plus the main integration checkout:

- **rio/CPU:** production presenter, `desktop.rs`, `desktop/v3d_present.rs`, `gpui_compositor.rs`, and rio tests.
- **GPUI/backends:** `r9-gpui` scene, software, atlas, text, window, Mali, V3D, and Venus code/tests.
- **Display/vsync:** `drivers/src/display/*`, `aarch64/src/platform/orangepi5pro/*`, `port/src/devgpu.rs`, `port/src/devdraw.rs`, and related tests.

The integration lead owns `docs/rio-gpui-full-scene/*`, `HowItWorks.md`, `UNSAFE-AUDIT.md`, merges, and final verification. At most three implementation worktrees may be active. Reuse them for dependent phases and remove each immediately after integration.

Standard affected checks:

```sh
cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml
cargo test -p drivers
cargo test -p port
cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test-9p
cargo xtask test-user
cargo xtask build --arch aarch64 --config orangepi5pro
git diff --check
```

Run only affected checks twice, without creating additional worktrees. Physical hardware evidence is required for final V3D/VOP2/Mali claims.
