# Plan r9 Rio Living Window Ornaments — Complete Implementation Plan

**Status:** orchestration-ready proposed implementation; no ornament code has landed
**Target:** `sys/src/libstd_r9/examples/rio/`
**Prerequisite:** integrated [`rio-gpui-full-scene`](../rio-gpui-full-scene/README.md) P0–P6 architecture; its physical gates remain independent and pending
**Concurrent execution:** [EXECUTION.md](EXECUTION.md)
**Orchestrator prompt:** [HANDOFF.md](HANDOFF.md)
**Evidence ledger:** [VERIFICATION.md](VERIFICATION.md)
**Original design/prototype:** [ornament-reference.md](ornament-reference.md)

The reference document preserves the procedural ideas and prototype code. This plan is authoritative wherever the two differ. In particular, the old `sys/src/cmd/rio` path, standalone mirror types, fixed four-pixel border assumption, direct `Display::screen` painting, damage-clipped rendering, optional `PaintedPath`, and standalone `rustc --test` gate are superseded.

## 1. Objective

Add opt-in, deterministic, procedural decorations outside stationary native rio windows. Decorations grow only after a configurable dwell interval, shed immediately when their window is moved/resized, remain transparent to input, and stop contributing timer deadlines when mature.

Four themes are in scope:

1. Moss, mushrooms, and hanging vines.
2. Supporting columns and stacked-window pillar ledges.
3. Architectural serif construction sketches.
4. Clothoid filigree with bounded occupancy avoidance.

The implementation must extend production rio without changing client window coordinates, `/dev/wsys` behavior, backend selection, or the full-scene rendering contract.

## 2. Current-state facts and constraints

- No ornament module, configuration option, wire key, or production test currently exists.
- Native production state is `WindowedDesktop` in `sys/src/libstd_r9/examples/rio/src/desktop.rs`.
- Production presentation selects V3D, then Mali, then CPU `/dev/draw`; `Native` owns scheduling and one complete presentation per scheduled frame.
- CPU production uses `FullScenePresenter` and `SceneRenderer::paint_range`.
- V3D and Mali share `V3dDesktop<P>` and build a complete `r9_gpui::Scene` in Prepaint.
- `SceneSnapshot` currently has no ornament revision; V3D/Mali may reuse a base scene for pointer-only frames.
- `ScenePrimitive` has no path variant. The initial implementation must not invent a Venus/V3D/Mali path pipeline.
- `GpuiCompositor`, `RioScenePresenter`, the generic wsys renderer, and `LegacyPresenter` are not the native production path. They are not substitutes for CPU and `V3dDesktop` integration.
- The rio crate is std-based and already has `r9-draw`, `r9-gpui`, and `r9-desktop-config` dependencies. Keep its existing `#![forbid(unsafe_code)]`; do not add a parallel `no_std` mirror or a new Cargo feature for basic geometry.
- `theme.borderWidth` is configurable. Use `Window::rect` / `WindowGeometry::outer()` and current desktop geometry; never reconstruct frames with a hard-coded `inset(4)`.
- `r9-desktop-config/CONTRACT.md` is a frozen v1 contract. The additive amendment in this plan requires explicit owner approval before implementation.

## 3. Non-negotiable invariants

### 3.1 Lifecycle and appearance

1. Ornaments are disabled by default. Disabled rio is pixel-compatible with the pre-feature implementation.
2. Only visible, settled windows are eligible. Hidden, closed, off-workspace, and actively moved/resized windows emit no ornament.
3. A window starts in Dormant when it becomes eligible. Dwell expiry creates its generator; growth eventually reaches Mature.
4. Move, resize, sweep start, cancellation with changed geometry, or label-driven theme change sheds the affected generator and starts a new dwell when settled.
5. Focus, terminal content, cursor changes, and restacking alone do not reseed a generator. Restacking can still change paint order and pillar ledges.
6. Every generator is deterministic for its `(WinId, canonical outer rectangle, theme, relevant theme configuration)` seed.
7. Removing or hiding a window removes all retained generator, cache, deadline, and pillar-dependency influence.

### 3.2 Exterior-only geometry and input

1. The owning window's canonical outer rectangle is forbidden to every ornament pixel, including tapered-stroke extents and antialiasing coverage. Checking only path center points is insufficient.
2. Every emitted primitive is clipped to the current screen. Higher windows occlude lower ornaments through normal back-to-front order; later overpainting is not a substitute for primitive clipping.
3. Ornaments add no hitboxes and do not expand `WindowManager::hit_test`, `WindowGeometry::hit`, window opaque footprints, or existing layout hitboxes.
4. Client `/dev/draw`, GUI publication, console, and `/dev/wsys` coordinates remain unchanged.
5. Native order per window is: optional shadow → exterior ornament → border/title as applicable → body/GUI/terminal. Sweep, menu, overlays, and pointer retain their existing positions above windows.

### 3.3 Full-scene rendering and presentation

1. Damage rectangles are scheduling/diagnostic hints only. They never become ornament paint clips, partial upload rectangles, partial `show`, `present_damage`, or partial VOP2 copies.
2. Every scheduled frame runs the existing Layout → Prepaint → Paint path and contains every current desktop and ornament primitive.
3. Idle frames run no phase, upload nothing, and present nothing.
4. Generators mutate retained state only during reconciliation/ticking before Layout. They never draw, flush, publish, acquire a target, or present.
5. CPU reconstructs complete base/overlay images and emits one complete show/flip. V3D/Mali emit one complete ordered `Scene` and call the selected presenter once in Paint.
6. `Native` remains the only production presentation owner. No ornament-specific presenter, direct `Display::screen` adapter, Venus resource, or backend flip is permitted.
7. Ornament visual revision participates in `SceneSnapshot` and invalidates V3D/Mali pointer-only base-scene reuse whenever art changes.
8. Backend release/vsync, atlas lifetime, bounded queues, and VOP2 complete-buffer behavior remain owned by the integrated full-scene implementation.

### 3.4 Safety and resource bounds

1. Pure safe Rust; no new `unsafe`, C dependency, shader runtime, or external rasterizer.
2. No unbounded loops, dimensions-derived arrays, generator counts, point lists, occupancy grids, primitive vectors, diagnostics, or frame queues. Native rio's window count is unchanged; only ornament retention is capped.
3. Initial implementation budgets are constants, not public Nix options:
   - `MAX_ORNAMENTED_WINDOWS = 32`;
   - `MAX_GENERATOR_BYTES_PER_WINDOW = 2097152` (2 MiB), covering every retained and in-flight generator allocation;
   - `MAX_ORNAMENT_MEMORY_BYTES_TOTAL = 8388608` (8 MiB), covering manager entries, every generator/cache, and temporary growth allocations;
   - `MAX_OCCUPANCY_GRID_BYTES_TOTAL = 2097152` (2 MiB) in addition to the aggregate memory cap;
   - `MAX_ORNAMENT_DIAGNOSTICS = 32`, implemented as fixed-size coded entries with coalesced repeat counts, not heap strings;
   - `MAX_PATH_POINTS_PER_STROKE = 512` and `MAX_POINTS_PER_WINDOW = 16384`;
   - `MAX_QUADS_PER_WINDOW = 4096` and `MAX_QUADS_TOTAL = 16384`;
   - `MAX_MOSS_BORDER_CELLS = 16384`, `MAX_MUSHROOMS_PER_WINDOW = 256`, and `MAX_VINES_PER_WINDOW = 64`;
   - `MAX_PILLAR_COLUMNS_PER_WINDOW = 64`;
   - `MAX_SERIF_PLATES_PER_WINDOW = 4`, `MAX_GUIDE_PATHS_PER_PLATE = 16`, and `MAX_BEZIER_PATHS_PER_PLATE = 8`;
   - `MAX_FILIGREE_TENDRILS = 28`;
   - `MAX_OCCUPANCY_GRID_CELLS = 262144` and `MAX_OCCUPANCY_GRID_BYTES = 1048576` per window (the reference four-byte cell makes these equivalent);
   - `MAX_CATCH_UP_MS = 2000`;
   - `MAX_PROCEDURAL_QUANTA_PER_TICK = 16`.
4. Use checked dimension/index/byte arithmetic before every allocation and `try_reserve` before Vec-like growth. The fixed-maximum manager map admits a new node only after count/byte reservation (BTreeMap has no `try_reserve`). This explicitly includes moss top/side arrays and mushroom/vine storage, pillar columns, serif/filigree paths, occupancy cells, cached quads, manager growth, and temporary raster storage. Do not use an unchecked `vec![...; width × height]` allocation.
5. The manager computes a `ResourceRequest` before constructing a generator and reserves additional bytes before every later growth allocation. Accounting uses allocated capacities plus fixed manager/entry overhead, includes retained and in-flight memory, and never treats quad count as a proxy for grid or generator memory. Labels are borrowed during reconciliation; the manager stores the resolved theme/fixed label fingerprint, not an unbounded label copy.
6. Generators must stay within these budgets without truncating a stroke into geometry that enters the owning outer rectangle. On per-generator overflow, clear/shed only the affected ornament, release its reservation, mark it terminal for the current generator incarnation, emit/coalesce one bounded diagnostic, and remove its deadline. Do not panic or retry the same overflow every tick.
7. Enforce window-count, aggregate-memory, aggregate-grid, and global-quad budgets in one deterministic admission pass over current visible windows back-to-front. Preserve accepted lower-window state; shed any window whose complete resource request would exceed a remaining budget, then continue in Z order. Never retain a partial generator/quad set or let BTreeMap ID order determine winners. Resource-shed windows have no generator or timer deadline and are reconsidered only on membership/resource changes; repeated pressure updates a coalesced diagnostic counter.
8. O5 may propose different budgets only with before/after memory, visual, and p50/p95/p99 evidence. Correctness and boundedness are not waived for visual fidelity.

## 4. Target architecture

```text
Nix services.desktop.ornaments
  -> r9-nixcfg typed/normalized projection
  -> r9-desktop-config validation + v1 svc/desktop.cfg
  -> ResolvedDesktop.ornaments retained by DesktopStyle
  -> WindowedDesktop.ornaments: RioOrnamentManager

Native event/input/config wakeup
  -> reconcile visible windows + DragMode + labels + style + now
  -> tick due generators using elapsed time
  -> visual revision changed? request one scheduled frame
  -> next ornament deadline participates in blocking wait

Layout (existing presenters)
  -> complete visible geometry, stacking, screen clips, GUI holes, hitboxes
  -> current ornament revision and cached backend-neutral quads

Prepaint (existing presenters)
  -> for each window: shadow, complete cached ornament quads, border, body
  -> complete CPU images or complete r9_gpui::Scene
  -> no generator mutation and no damage clip

Paint (existing presenters only)
  -> clear/render complete target
  -> submit and present complete target once under backend release/vsync
```

The manager owns retained lifecycle and cached current quads. Caching those quads is a procedural-generation optimization only; it is not a retained screen region and never permits partial painting.

### 4.1 Core module layout

Use a directory module so four theme agents can work concurrently:

```text
rio/src/ornament/
  mod.rs        public types, ThemeGenerator, exports
  manager.rs    reconciliation, lifecycle, revisions, deadlines, diagnostics
  math.rs       SplitMix64, deterministic math, finite/range helpers
  raster.rs     common exterior clipping, tapered strokes, run/quad emission
  moss.rs
  pillars.rs
  serifs.rs
  filigree.rs
```

Use real `r9_draw::geom::{Point, Rectangle}` and the shared desktop RGBA/color representation. `rio/src/lib.rs` registration is an integration-lead change. Do not paste the reference document's standalone type mirror into production.

### 4.2 Core contract

The exact Rust field visibility may follow crate conventions, but the following semantic API must exist:

```text
OrnamentWindowSnapshot {
  id, outer, z_position, label, interacting
}

OrnamentUpdate {
  visual_changed,
  scheduling_bounds,   // old ∪ new visible bounds; hints only
}

RioOrnamentManager::configure(validated_settings, now)
RioOrnamentManager::reconcile(visible_back_to_front, screen, now) -> OrnamentUpdate
RioOrnamentManager::tick(now, screen) -> OrnamentUpdate
RioOrnamentManager::next_deadline() -> Option<absolute_ms>
RioOrnamentManager::quads_for_window(id) -> &[OrnamentQuad]
RioOrnamentManager::visual_revision() -> u64
RioOrnamentManager::resource_stats() -> { windows, bytes, grid_bytes, quads, shed }
RioOrnamentManager::take_diagnostics() -> bounded fixed-size entries
```

`z_position` is derived from `WindowManager::visible_windows()`, not independently maintained as authoritative state. `interacting` is derived from `DragMode::{Moving, Resizing, SweepResize}` for the owning ID. Reconciliation runs after input/wctl/config/seat processing and before presenters construct snapshots, so all native mutation sources converge on one seam.

`OrnamentQuad` contains an integer screen-space rectangle and straight-alpha color. It contains no hitbox, resource ID, fence, presentation tag, or backend handle.

### 4.3 Revision discipline

- Every mutation that changes the emitted ordered quad sequence increments the manager's visual revision, including mushroom spawning, entry replacement, growth, sway, ledge changes, hide/remove, disable, and theme changes.
- Compare regenerated cached quads (or an equivalent deterministic fingerprint) after a generator step; do not rely solely on a generator's manual `bool`, which the prototype could miss when spawning fungi.
- `visual_changed` is independent of whether scheduling bounds are empty.
- `SceneSnapshot` carries the revision used by both CPU and hardware presenters. A changed revision admits a frame and suppresses pointer-only base-scene reuse.
- A no-op timeout, identical reconciliation, or quantized sway frame with identical quads does not increment the revision or request a frame.

## 5. Declarative configuration contract

### 5.1 Public options and defaults

```nix
services.desktop.ornaments = {
  enable = false;
  dwellDelayMs = 10000;
  growthTickMs = 125;
  defaultTheme = "by-label";
  pillarLedges = "windows";
  pillarFade = "bayer-dither";
  vineSway = false;
};
```

| Option | Type and inclusive validation | Runtime meaning |
|---|---|---|
| `enable` | bool | Master opt-in; false preserves classic frames |
| `dwellDelayMs` | integer `0…3600000` | Stillness before generator creation |
| `growthTickMs` | integer `10…2000` | State-sampling cadence only; never zero; upper bound matches the catch-up budget |
| `defaultTheme` | `moss`, `pillars`, `serifs`, `filigree`, `by-label` | Fixed theme or label mapping |
| `pillarLedges` | `windows`, `screen-bottom` | Pillar landing policy |
| `pillarFade` | `bayer-dither`, `smooth-alpha` | Capital/shaft/base appearance policy |
| `vineSway` | bool | Enables periodic animation only when eligible vines exist |

Validation occurs on signed values before unsigned conversion and preserves first-failure parity between Nix assertions and `r9-desktop-config`. Insert these rows after the existing scroll validation and before startup-window validation:

| Order | Paths | Code |
|---|---|---|
| 24a | `ornaments.dwellDelayMs`, then `ornaments.growthTickMs` | `E_DESKTOP_ORNAMENT_TIMING` |
| 24b | `ornaments.defaultTheme` | `E_DESKTOP_ORNAMENT_THEME` |
| 24c | `ornaments.pillarLedges`, then `ornaments.pillarFade` | `E_DESKTOP_ORNAMENT_PILLAR` |

Add corresponding `ErrorCode::{OrnamentTiming, OrnamentTheme, OrnamentPillar}` variants. The two booleans cannot fail semantic validation.

`by-label` uses the existing case-sensitive label substring precedence:

1. `acme` or `sam` → serifs;
2. `stats`, `winwatch`, or `faces` → pillars;
3. `page` or `proof` → filigree;
4. everything else → moss.

### 5.2 Required configuration layers

Update all existing layers, not a side channel:

- Nix option declarations/assertions in `nix/modules/r9/desktop-apps.nix`.
- Normalized node projection in `nix/modules/r9-node-options.nix`.
- Closed option tree, typed `DesktopRole`, canonical leaves/JSON, projection, and emission in `r9-nixcfg`.
- Registered fixtures in `gates/nixcfg/parity-fixtures.nix` and `tools/nixcfg-parity/src/lib.rs`, plus the option/artifact audit in `tools/nixcfg-parity/tests/options.rs`. Map `services.desktop.ornaments.enable` to `desktop.cfg` and include an enabled positive fixture.
- `RawDesktopSettings`, validated `DesktopSettings`, `to_raw`, validation, `ResolvedDesktop`, and error codes in `r9-desktop-config`.
- `svc/desktop.cfg` fixed keys, optional-default encoding, decoding, duplicate/unknown/missing handling, fixtures, and `CONTRACT.md` amendment.
- Existing r9-rebuild generation tests if exhaustive public-struct changes require them. Generation already encodes `DesktopSettings`; no new writer is needed.

### 5.3 Wire compatibility

Keep `version=1` through an explicit owner-approved additive amendment:

- All seven keys are optional at their defaults, so every existing fixture remains byte-identical. Their bytewise scalar order is `ornaments.defaultTheme`, `ornaments.dwellDelayMs`, `ornaments.enable`, `ornaments.growthTickMs`, `ornaments.pillarFade`, `ornaments.pillarLedges`, `ornaments.vineSway`.
- Encode every non-default value in that sorted order. `enable=false` is omitted when default; non-default dormant settings remain representable even while disabled.
- Absent keys decode to defaults. Explicit default values decode and re-encode as omissions.
- Duplicates and malformed values fail closed. Older readers may reject new keys as unknown; rio and r9-rebuild ship together.
- Headerless legacy configuration cannot carry non-default ornaments; legacy defaults remain valid.
- Update `r9-desktop-config/CONTRACT.md` with validation order, wire ordering, omission, and compatibility rules.

### 5.4 Initial load and live activation

`DesktopStyle` already retains `ResolvedDesktop`; use its validated ornament settings rather than adding them to the generic GPUI theme.

- Startup configures the manager before the first frame.
- Existing neutral-pointer/modal-safe activation applies changes between frames.
- Disable clears all generators and schedules a complete frame.
- `defaultTheme` changes rebuild affected generators after a new dwell. A by-label label change does the same for that window and must now mark the desktop dirty.
- Pillar ledge/fade changes rebuild pillar generators with correct current timestamps.
- Dwell/cadence changes preserve existing generator progress but recompute deadlines and set the last-sample timestamp to activation time, preventing a bogus large elapsed step.
- Sway changes preserve structural growth, refresh cached quads/deadlines, and invalidate if visible pixels change.
- Resize, seat generation changes, fallback, and recovery force the existing complete repaint; reconciliation updates screen clips and pillar screen-bottom targets.

## 6. Lifecycle and timing specification

### 6.1 Reconciliation

On every native loop iteration before presentation, construct snapshots only from currently visible back-to-front windows:

- Add a missing eligible window as Dormant at `now`.
- Remove stale IDs and their generators/caches.
- Detect outer geometry changes, shed the old generator, and reseed only after a settled dwell.
- Derive active interaction from `DragMode`; Sweeping emits no art and has no growth deadline.
- Derive theme from current label/settings.
- Update paint ordering and recompute pillar dependencies from visible stationary windows below the owner in Z order.
- Treat hide/off-workspace as removal. Unhide/re-entry starts a fresh dwell.
- Return old/new scheduling bounds and a separate visual-change flag.

This reconciliation covers pointer movement, menu gestures, native `WinDevNotice::Wctl`, `Label`, close, launch, virtual desktops, sticky changes, and cancellation without duplicating mutation logic in each caller.

### 6.2 State machine

```text
absent/hidden/off-workspace
  -> Dormant { settled_at_ms }          when visible and settled
  -> Sweeping                           during owning move/resize
  -> Dormant { settled_at_ms = now }    after settled release/geometry

Dormant -> Growing { last_tick_ms = now, elapsed_ms = 0 } at dwell expiry
Growing -> Mature                                    when generator is static and complete
Growing/Mature -> absent                on close/hide/disable
Growing/Mature -> Dormant/Sweeping      on geometry/theme disturbance
```

Pillar ledge revalidation that changes geometry sets `last_tick_ms = now` or constructs a correctly timestamped replacement. Never use `last_tick_ms = 0`.

### 6.3 Elapsed-time growth

- All four themes use elapsed milliseconds as their authoritative growth input.
- `growthTickMs` changes sampling frequency and frame coalescing, not intrinsic growth speed.
- Pillars and serifs retain elapsed-time progress. Moss and filigree convert the reference prototype's default 125 ms procedural quanta into accumulated virtual time; the prose's contradictory multi-minute estimates are non-normative.
- Dwell expiry initializes the generator at `elapsed_ms = 0` and schedules its first growth deadline. Do not inject one `growthTickMs` of artificial progress at creation.
- Use `u64` durations and saturating arithmetic. Do not cast unchecked to `u32`.
- For a late callback, use `min(now - last_tick_ms, MAX_CATCH_UP_MS)`. Process at most 16 reference quanta (16 × 125 ms = 2000 ms), retain only the sub-quantum remainder, and discard excess whole late quanta. Thus a callback can never spiral through an unbounded backlog; ordinary configured intervals up to 2000 ms do not change intrinsic growth speed.
- A delayed callback follows the same state transition rules as ordinary callbacks and schedules only if the cached visible quads changed.

### 6.4 Deadlines and idle behavior

`next_deadline()` returns the earliest dwell/growth/sway deadline, or `None` when no ornament-owned work exists.

- Add it to the existing event-loop deadline minimum.
- At timeout, reconcile/tick first, then set `changes.dirty` only for an actual visual revision change.
- Feed optional old/new bounds to the existing presenter invalidation methods as scheduling hints and request the existing depth-one frame scheduler.
- Mature static generators, disabled mode, empty desktops, hidden windows, and swept windows contribute no deadline.
- With `vineSway=false`, maturity means zero ornament-owned timer wakeups and zero ornament-only frames.
- With `vineSway=true`, only a moss generator with eligible visible vines contributes periodic deadlines. No eligible vines means no sway timer.
- This is not a claim of zero total process wakeups: config polling, managed seats, GUI polling, pointer chords, and recovery timers remain independent.
- The growth deadline is not a render/vsync clock. Presentation still occurs under the selected backend's release/vsync contract.

## 7. Canonical backend-neutral rendering

### 7.1 One geometry representation

All backends consume the same ordered `OrnamentQuad` sequence. Pixel themes emit rectangles directly. Serif and filigree emit tapered paths into the common rasterizer, which converts them to integer rectangles/quads during retained-state refresh.

Do not add `PaintedPath`, a new `ScenePrimitive::Path`, backend-specific Bézier shaders, or a separate hardware-antialiasing path in the initial implementation. CPU and GPU must not use different curve coverage models.

### 7.2 Exterior clipping and stroke rasterization

The common rasterizer:

1. Canonicalizes finite coordinates and rejects invalid/degenerate input.
2. Computes stroke extents including width, not just center-line bounds.
3. Intersects output with the current screen.
4. Subtracts the owning outer rectangle, producing only exterior fragments.
5. Emits deterministic ordered integer quads with bounded counts.
6. Optionally coalesces adjacent equal-color runs only when doing so preserves order and alpha semantics.

A rectangular subtraction may produce up to four exterior bands per source rectangle. Curves must be clipped after their width is applied. Tests cover negative coordinates, every screen edge, tiny/huge widths, NaN/infinity rejection, and overlapping translucent quads.

Canonical host-oracle compositing is straight-alpha source-over over the opaque desktop with per-channel rounded integer arithmetic:

```text
out = (src * src_alpha + dst * (255 - src_alpha) + 127) / 255
```

The CPU ornament adapter and the r9-gpui full-scene oracle must both use this rule for ornament quads. If the generic CPU `Canvas::over` truncates, implement the canonical rule locally in the ornament adapter rather than changing unrelated desktop body pixels or silently accepting backend drift. Opaque and translucent host oracle pixels, including repeated overlaps, require exact equality; structural `Scene` equality alone is insufficient.

Physical capture acceptance distinguishes arithmetic from hardware fixed-point behavior. Same-backend incremental output must exactly match its fresh full-frame oracle. Opaque cross-backend ornament patches require exact pixels. An isolated translucent quad over an opaque control background may differ by at most one channel unit only when the named hardware backend documents that rounding difference; stacked translucent hardware output is compared with that backend's own from-scratch oracle, not waved through with an unbounded cross-backend tolerance.

### 7.3 CPU integration

Extend `effects.rs` with a small ordered ornament-quad layer/adapter using existing `Canvas` clipping and the canonical rounded source-over semantics above. In `SceneRenderer::paint_range`, emit each window's complete cached quads after its optional shadow and before its border/body.

This occurs inside every existing GUI/overlay `Slice`, so higher windows and overlays retain correct occlusion. `FullScenePresenter` continues to reconstruct and upload complete images and show the full screen once. Do not integrate with `LegacyPresenter` as a production shortcut.

### 7.4 V3D/Mali integration

In `V3dDesktop::prepaint`, after the optional shadow and before border emission:

- append every cached ornament quad as `ScenePrimitive::Quad`;
- set its primitive clip to the screen and preserve sequence order;
- use the shared desktop color conversion and canonical rounded source-over host-oracle semantics;
- do not add corner radii, hitboxes, a new atlas, or a presentation operation.

Compare the complete `Scene` structurally and render it through the existing r9-gpui full-scene oracle for exact host pixels, including translucent overlaps. Ornament revisions invalidate `base_scene` and prevent `pointer_only` reuse. Pointer-only frames with unchanged revision may clone the complete cached base scene because it already contains the current ornaments; Paint still renders the complete target once.

No r9-gpui change is expected. If a defect requires one, stop and route it through the ownership/full-scene gate rather than expanding this program implicitly.

### 7.5 Generic GPUI and wsys paths

`GpuiCompositor`/`RioScenePresenter` and the separate wsys renderer are not native production prerequisites. Leave their existing APIs disabled-by-default unless a newly identified production caller requires ornament parity.

If such a caller is approved, add an explicit ornament snapshot adapter through Layout → Prepaint → Paint. Exterior paint clips must not expand the window's input or opaque occlusion footprint. Do not silently expand generic GPUI scope or add a path family as part of the native critical path.

### 7.6 Atlases and resources

The quad implementation needs no ornament atlas. Any later cached-sprite optimization is a separate measured change and must use the existing shared atlas, real upload commands, backend-neutral pixels, safe deferred writes, and fallback lifetime rules. It must still emit a complete scene and complete presentation every scheduled frame.

## 8. Theme implementation contracts

The reference prototype supplies the procedural baseline. Each theme agent owns only its module and test file; common math/raster/manager changes belong to the core lead.

| Theme | Required behavior | Required tests beyond common exterior/revision tests |
|---|---|---|
| **Moss** | SplitMix64-seeded top/side cellular growth; muted green shading; pinhead/spotted/shelf fungi; braided hanging vines; optional quantized sway; elapsed-time conversion of reference quanta | Every visual mutation schedules, including fungus-only changes; stage thresholds; sway only with vines; no-sway maturity and deadline removal |
| **Pillars** | Corner/intermediate shafts at reference spacing; capitals/plinths then fluted shafts; Bayer or smooth-alpha fade; screen-bottom or visible lower-window ledges | Candidate below owner in Z; hidden/swept/off-workspace exclusion; move/hide/close revalidation; correct reset timestamps; both fade modes |
| **Serifs** | Three overlapping construction/compass/ink passes; guide lines/arcs; tapered cubic Bézier terminals through common rasterizer | Partial-pass determinism; stroke extents exterior; point/quad budgets; elapsed-time maturity |
| **Filigree** | Six primary clothoid stems; bounded counter-curling buds; exterior occupancy grid; obstacle finials; at most the reference tendril count | `dt`-independent intrinsic speed; grid bounds/memory; no guard/window intrusion; finite curvature/widths; terminal maturity |

Theme tests must compare deterministic primitive sequences at representative timestamps, not only count non-empty output. Every final primitive is checked against screen and owning outer rectangle, including stroke width.

## 9. Phased implementation and integration gates

Task IDs, exclusive file ownership, and concurrent agent assignments are normative in [EXECUTION.md](EXECUTION.md).

### O0 — Baseline, contracts, and RED oracles

- Record baseline commits/tests, worktrees, production wiring, and disabled-classic control pixels.
- Obtain owner approval for the additive frozen-v1 config amendment.
- Pin manager/config/raster APIs and resource budgets.
- Add RED lifecycle, revision, raster, full-frame, and invalid-config scenarios.
- Preserve the original prototype as reference only.

**Gate:** ownership and dependencies are unambiguous; disabled defaults and the production CPU/V3D/Mali seams have executable tests; no direct-draw/damage-paint design remains.

### O1 — Configuration and retained core

- Implement the additive Nix → normalized spec → r9-nixcfg → r9-desktop-config → `ResolvedDesktop` chain.
- Implement manager reconciliation, lifecycle, revision, deadlines, deterministic math, raster clipping, and bounded diagnostics.
- Keep the feature disabled until production integration.

**Gate:** old configuration fixtures are byte-stable; valid/invalid parity passes; core lifecycle/raster tests pass without any renderer changes.

### O2 — Four themes and backend adapters

- Implement moss, pillars, serifs, and filigree concurrently against the frozen core API.
- Implement CPU quad drawing and V3D/Mali scene emission adapters against recording oracles.
- Keep all generation and raster work outside Paint.

**Gate:** all theme suites and recording-adapter order/clip tests pass; no new GPUI primitive or presentation route exists.

### O3 — Production lifecycle, scheduler, CPU, and reload

- Own the manager in `WindowedDesktop`; configure it from `DesktopStyle.resolved`.
- Reconcile all visible-window and interaction sources before snapshots/presentation.
- Add revision to shared snapshots and ornament deadline to the native event loop.
- Wire live activation, label changes, resize, seat changes, and fallback invalidation.
- Integrate CPU per-window ordering in every GUI/overlay slice.

**Gate:** production CPU matches a fresh full-frame oracle after every growth/removal/lifecycle transition; idle frames do nothing; exactly one full-screen show occurs for scheduled frames.

### O4 — V3D/Mali complete-scene parity

- Integrate ordered ornament quads into `V3dDesktop::prepaint`.
- Prove revision/base-cache, pointer-only, GUI atlas, clipping, fallback, and recovery behavior.
- Audit every actual production caller; keep generic test-only GPUI/wsys paths out unless explicitly required and approved.

**Gate:** V3D and Mali mocks receive complete correctly ordered scenes and one Paint render; their r9-gpui oracle pixels exactly match canonical CPU ornament output, including translucent overlaps. No stale base scene or second presentation occurs. Physical success is not claimed.

### O5 — Symmetric gates, stress, performance, and documentation

- Add a four-window labeled QEMU scenario for before dwell, growth, maturity, move/resize, hide/close, reload, and disabled control on x86_64 and aarch64. Register its `flake.nix` app and xtask full-gate entry; every referenced app must exist.
- Run sustained overlapping text/GUI/ornament scenes, atlas eviction, reset/fallback/recovery, oversized-grid rejection, and resource-admission tests with more than 32 windows plus low- or zero-quad generators that exhaust aggregate grid/memory budgets before quad limits.
- Measure tick/raster/frame p50/p95/p99 and retained memory at named screen sizes.
- Run affected checks twice after final integration; update `HowItWorks.md`, config docs, `UNSAFE-AUDIT.md` if applicable, and [VERIFICATION.md](VERIFICATION.md).

**Gate:** H/D/Q evidence is recorded separately, performance/memory are bounded and measured, documentation matches actual behavior, and worker worktrees are pruned safely.

### O6 — Physical acceptance

- On Orange Pi 5 Pro/RK3588S, exercise CPU full upload plus VOP2 complete flips. Exercise Mali there only if its real production display backend exists; otherwise record its explicit fail-closed status. RK3588S has no VideoCore/V3D path.
- V3D physical validation is scope-pending: `.planning/PROJECT.md` explicitly marks Raspberry Pi hardware out of scope. Do not run or require Raspberry Pi 4B/BCM2711 without an explicit owner scope decision. Without that decision, record V3D physical evidence as out-of-scope/pending and make no physical V3D claim; never attribute it to Orange Pi.
- Validate ordering, screen edges, occlusion, move/resize shedding, stale-buffer resistance, release/vsync ownership, sustained input, and the physical pixel rules in §7.2 on each authorized board/backend.

**Gate:** physical logs/captures/timings support each claimed authorized backend, and the V3D scope decision is explicit. Host completion without required authorized evidence is reported as “host/QEMU complete; physical gates pending,” not full release completion. Out-of-scope V3D is never represented as a passed physical gate.

## 10. Verification summary

The detailed matrix and evidence ledger are in [VERIFICATION.md](VERIFICATION.md). Completion requires all applicable categories:

- Configuration defaults, validation, wire compatibility, emission, and Nix parity.
- Lifecycle completeness and stale-state removal.
- Deterministic elapsed-time generators and bounded raster output.
- Strict exterior geometry, screen clips, back-to-front order, and unchanged input hitboxes.
- Production CPU full-frame oracle equality and complete V3D/Mali scenes.
- Ornament-aware snapshot/base-cache revision behavior.
- Idle/no-op suppression and zero ornament-owned deadlines at static maturity.
- One complete presentation per scheduled frame under backend release/vsync.
- Sustained-load memory/performance evidence and repeat checks.
- Symmetric QEMU evidence and separately named physical results.

## 11. Deliverables and completion report

The implementation is expected to produce:

- `rio/src/ornament/**` with four generators, lifecycle manager, deterministic math, and common rasterizer.
- Native CPU/V3D/Mali integration in existing production presenters.
- End-to-end Nix/desktop configuration and live reload.
- Focused unit/integration tests, full-frame oracles, sustained-load tests, and symmetric QEMU gate wiring.
- Updated user/config/architecture documentation and the completed evidence ledger.
- At most the approved execution worktrees, removed after clean integration.

The orchestrator's final report must include phase/task status, atomic commit IDs, files changed, conflicts resolved, exact checks and repeat results, H/D/Q/P evidence classification, performance/memory results, owner approvals, worktree cleanup, and every remaining physical or out-of-scope item. No push occurs without explicit owner approval.
