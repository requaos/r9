# Production wiring map (P0 baseline)

**Status:** P0 baseline recorded 2026-12-24; no production behavior changed.

This file pins the production selection order and identifies every path that
can still perform partial painting, partial upload, or partial scanout. It is
the baseline that the later phases must remove or prove gone.

## 1. Production backend priority

`rio::desktop::serve` selects the presentation stack in this fixed priority:

1. **V3D** (`desktop/v3d_present.rs::V3dRecovery::open_system`) when the
   session is physical and `R9_RIO_NO_V3D` is unset.
2. **Mali** (`desktop/v3d_present.rs::MaliRecovery::open_system`) when the
   session is physical, `R9_RIO_NO_MALI` is unset, and V3D did not enter
   `V3dState::Hardware`.
3. **CPU `/dev/draw`** (`rio::desktop::Presenter`, legacy damage presenter)
   whenever neither GPU path reports `V3dPresentOutcome::Hardware`.

`Native::present` (`desktop.rs`) enforces the same order per frame:

```text
V3dRecovery::present -> Hardware? return
MaliRecovery::present -> Hardware? return
legacy Presenter::present over DrawTarget/DeviceSurface
```

`Native::present` is also where the fallback invalidations
(`take_software_invalidate()`) are propagated to the legacy presenter.

`rio::gpui_compositor::RioScenePresenter` has the right high-level full-scene
gate (`render_damaged`/`render_model` skip idle frames, render the complete
scene on dirty frames, full repaint pending after fallback/resize), but at P0
it is referenced only by tests (`tests/p3_composition.rs`), not by
`desktop.rs` production wiring.

### Ownership breaks at baseline

- `Presenter::new(composite.mode())` is constructed unconditionally at
  `desktop.rs` (`serve`, near line 3844) and is the production software
  presenter.
- `V3dDesktop` and `MaliDesktop` (the native scene presenters) build complete
  `Scene`s and call `render_damaged`, but `MaliPresenter::render_damaged`
  reports per-rectangle `display/damage` and GPU backends still own private
  atlases while `TextPainter` owns another.
- `R9Window` publishes any `PresentedFrame.gpu_res_id` through
  `bind-gpu` (a Venus/`/dev/wsys` namespace), even for native Mali BO ids and
  V3D GPU virtual addresses, and native Mali/V3D already flipped independently.
- `desktop/v3d_present.rs` has no display-release ownership for Mali; its
  deferred mode only waits on target GPU fences (see its module comment).

## 2. Partial-update paths to remove

| Path | Location | Baseline behavior | Phase |
|---|---|---|---|
| Legacy damage presenter | `desktop.rs` `Presenter::present` | uploads software slices/gui images and calls `surface.show(rect)` per damaged rectangle; pointer drawn separately | P2 |
| Legacy surface API | `desktop.rs` `Surface::{upload, gui, show, pointer}` | per-rect upload/show is the only software presentation contract | P2 |
| SharedDisplay dirty tiles | `r9-gpui/src/software.rs` `SharedDisplay` | retains previous RGBA frame and uploads only dirty 64px tile rows; no target clear/background | P1 |
| Mali per-rect damage | `r9-gpui/src/mali/presenter.rs` `present_damage` / `render_damaged`, `mali/namespace.rs` | writes `damage x y w h` to `display/damage` before each flip | P2 |
| VOP2 per-buffer dirty history | `drivers/src/display/vop2.rs` `compose` / `queue_flip` | copies only the dirty rect into the alternating back buffer; `buffer_cursor_rect` per buffer | P1 |
| VOP2 pending flip error | `aarch64/src/platform/orangepi5pro/hdmi.rs` `native_scanout` | returns `"flip still pending"` if a flip is pending past timeout | P1/P4 |
| Present queue damage API | `drivers/src/display/present.rs` `FrameSubmission.damage`, `FlipTarget::queue_flip(damage)` | stores/forwards partial damage rects | P2 |
| `#i` flush damage | `port/src/devdraw.rs` `pending_flush` / `scanout_hook(fb, Some(rect))` | hook receives an optional dirty rect from `flush_bounds` | P2/P4 (owner approval required for `port/src`) |
| SimpleFB scanout | `drivers/src/display/simplefb.rs` `scanout_flush(dst, fb, dirty)` | updates only the dirty hook rect | P1/P2 |
| Mali display | `port/src/devgpu.rs` `MaliDisplayBackend` not published by platform | namespace exposes display nodes but reports "not bound"; no production display backend | P3 |

## 3. Scene, atlas, and ordering baseline

- `SceneBatcher::stage` (`r9-gpui/src/scene.rs`) packs primitives into five
  family buffers and emits one draw call per family in fixed family order,
  changing back-to-front visible order for interleaved primitives. It does not
  encode `Scene.background`, and it records `AtlasUpload`s without emitting
  pixel-upload commands.
- `TextPainter` owns a `GlyphAtlas`; `VenusScenePresenter`, `MaliPresenter`,
  `V3dPresenter`, and `V3dDesktop` each construct their own `GlyphAtlas`.
- `SoftwareScenePresenter` calls `fill_rect`/`blend_mask` in scene order but
  ignores every `clip` except on monochrome mask sprites and never clears the
  target or applies `Scene.background`.
- `CompositionTracker` snapshots layer geometry, `revision`, and shadow hashes,
  but not primitive pixels; content changes without a manual revision bump are
  invisible to damage scheduling.

## 4. Presentation identity and double presentation baseline

- `PresentedFrame` (`r9-gpui/src/presenter.rs`) has one overloaded
  `gpu_res_id: Option<GpuResId>` field:
  - Venus: target `GpuResId` (valid `bind-gpu` identifier).
  - Mali: target BO id (not a Venus resource id).
  - V3D: target GPU virtual address (not a Venus resource id).
- `R9Window::present_frame` (`r9-gpui/src/window.rs`) calls
  `present_venus(gpu_res_id, ...)`, writing `bind-gpu ...` to the window's
  `wctl` for all three backends. Native Mali/V3D presenters also flip directly
  through their device transports, so this is a second presentation.

## 5. Vsync, release, and scheduling baseline

- `FRAME_MS = 16` (`desktop.rs` `Composite::poll`) is a gui damage-poll
  interval, not a vsync/render timer or guarantee.
- VOP2 uses a vblank atomic flip in `Vop2Display::handle_vblank` and signals
  an out fence only at vblank; one pending flip slot exists and a second
  `queue_flip` is rejected while pending.
- `FrameSwapchain` (`r9-gpui/src/composition.rs`) models GPU-fence and
  display-release ownership in host tests but is not integrated into the
  production presenter.
- Mali deferred mode waits on target GPU fences before target reuse; no
  display-release fence is exposed by `MaliDevice`.

## 6. Test classification

Tests added in P0 are classified in their source comments:

- **Host mocks:** in-memory software framebuffer/surface, `MockDraw`,
  `MockWsys`, `MockMaliDevice`, `MockDevice` (V3D), `MockGpu`, `MockMem` /
  `MockFlipTarget` tests.
- **Device-packet oracles:** decoding scene batch command streams, Mali jobs,
  V3D BCL/RCL bytes, VOP2 framebuffer memory contents, and draw wire packets.
  These prove host-visible behavior and command/memory contracts only.
- **Physical-hardware gates:** real Orange Pi 5 Pro V3D/VOP2/Mali scanout,
  vblank IRQ timing, HDMI link stability, and physical GPU pixel readback.
  These remain pending and are not satisfied by mocks or packet oracles.
