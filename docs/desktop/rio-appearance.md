# Rio appearance and window ornamentation

> **Status:** Current implementation; verification boundaries noted below.
> **Verified against:** `a725147fdb53a117afc850a36e4553fafa671837`; relevant rio, GPUI, application, and r9term sources are unchanged from the documentation baseline.
> **Scope:** Native `rio`, its declarative appearance configuration, the shared full-scene renderer, and living window ornaments. Remote terminal rendering is covered by [Desktop applications and r9term](applications-and-terminal.md).

The `implementation not started` lines in the full-scene and ornament package READMEs are stale. Production code now exists under [`sys/src/libstd_r9/examples/rio/`](../../sys/src/libstd_r9/examples/rio/) and [`sys/src/lib/r9-gpui/`](../../sys/src/lib/r9-gpui/). The [full-scene ledger](../rio-gpui-full-scene/VERIFICATION.md) and [ornament ledger](../rio-living-window-ornaments/VERIFICATION.md), rather than those README status lines, record the evidence boundary: substantial host implementation and host evidence exist, ornament QEMU scenarios are wired but unexecuted, and physical display evidence remains pending.

## Declarative appearance

### Configuration flow

A desktop configuration follows one typed path rather than being parsed independently by each consumer:

1. `services.desktop` in Nix is validated by the host module or `r9-nixcfg`.
2. `r9-rebuild` writes a generation containing `svc/desktop.cfg`.
3. `rio` decodes the file with `r9-desktop-config`, resolves presets and inherited values, prepares wallpaper and font assets away from the event loop, and activates a `DesktopStyle` snapshot.
4. CPU, V3D, and Mali scene construction consume that retained style. Ornament settings reach the retained `RioOrnamentManager` through the same snapshot.

The [frozen v1 contract](../../sys/src/lib/r9-desktop-config/CONTRACT.md) defines validation order, resolution, and bytes. `desktop.cfg` is UTF-8, at most 65,536 bytes, and rejects unknown or duplicate keys, malformed values, CR, invalid UTF-8, and oversized input. Additive appearance and ornament keys are omitted at their defaults, so classic fixtures remain byte-identical. Headerless legacy files cannot carry the new settings. Generate this file; do not hand-edit it.

At runtime, source precedence is `rio -c PATH`, then `R9_RIO_CONFIG`, then `/cfg/r9/current`, then built-in classic settings. A normal login follows the current generation and polls it every second. A pinned `-c` or environment-selected file is reread through the Button-3 **Reload** action. A bad reload keeps the last good configuration; a bad startup configuration falls back to classic. Activation waits for a neutral pointer with no menu, sweep, or drag in progress, preserving windows, shell processes, focus, Z-order, workspaces, and snarf. Launch metadata still takes effect at the next login rather than relaunching programs during reload.

Use `r9-rebuild check` to validate, `build` to stage without changing the screen, and `switch` to select a generation. `switch --apply` reconciles other services but does not restart `rio`. See the [operator guide](../r9-desktop-customization.md) for commands, diagnostics, palette roles, mouse grammar, scrolling, and asset limits; the [generated option reference](../r9-nix-options-reference.md) is the complete option inventory.

### Appearance controls

| Area | Current behavior |
|---|---|
| Presets and colors | `plan9-classic`, `dark`, and `light`, with per-role `#RRGGBB` or `#RRGGBBAA` overrides. Explicit values override the preset; `background.color` overrides the resolved desktop role. Classic is the default. |
| Window geometry | Border width, rounded outer windows, and optional one-pixel bevels. Radii clamp to the actual rectangle; the inner radius accounts for border width. Transparent rounded corners do not acquire window hit area. |
| Menus and scrollbars | Independent menu/item/track/thumb radii, item gap and inset, normal item color, and configurable item bevels. Hit geometry follows the implemented menu layout rather than an arbitrary CSS engine. |
| Wallpaper | A solid resolved color or a bounded guest image with cover, contain, stretch, center, or tile behavior. Decode/rescale results are cached; asset failure keeps the rest of the configuration and falls back with a bounded diagnostic. |
| Shell text | Built-in, Plan 9 bitmap, or TTF/OTF faces, with ordered TTF/OTF fallbacks, scaling, spacing, weight, antialiasing, and optional 24-bit SGR color. These settings affect rio-drawn shell windows, not arbitrary application pixels. |
| Effects | Drop shadows and focused/unfocused body opacity in the native compositor. External `#G` surfaces remain opaque; generic presenter capabilities are reported conservatively rather than inferred from configuration. |
| Input | Logical three-button remapping and chords, modifier bindings when `mousex` is available, wheel enable/disable, direction, target selection, and line/page steps. |
| Launch layout | `autoLaunch`, `startupWindows`, virtual-desktop count, and `vdbar` metadata are carried in the same file but are not appearance reload triggers. |

Two complete, checked-in style examples are [modern flat](../examples/desktop-modern.nix) and [modern beveled](../examples/desktop-modern-3d.nix). The following adds ornaments to a compact dark configuration:

```nix
{ ... }:
{
  services.desktop = {
    enable = true;

    theme = {
      preset = "dark";
      borderWidth = 2;
      window.cornerRadius = 10;
      menu = {
        cornerRadius = 12;
        itemGap = 2;
        itemInset = 3;
      };
      scrollbar = {
        trackCornerRadius = 5;
        thumbCornerRadius = 5;
      };
      colors = {
        focusBorder = "#65C5BB";
        idleBorder = "#495563";
        menuItemBg = "#273139";
      };
    };

    effects.dropShadow = {
      enable = true;
      offsetX = 0;
      offsetY = 5;
      radius = 12;
      opacity = 30;
    };

    ornaments = {
      enable = true;
      dwellDelayMs = 4000;
      growthTickMs = 250;
      defaultTheme = "by-label";
      pillarLedges = "windows";
      pillarFade = "smooth-alpha";
      vineSway = false;
    };
  };
}
```

Among the other required default scalar lines, the generated `svc/desktop.cfg` contains:

```text
version=1
vdbar=true
workspaces=4
autolaunch=acme
effects.dropShadow.enable=true
effects.dropShadow.offsetX=0
effects.dropShadow.offsetY=5
effects.dropShadow.opacity=30
effects.dropShadow.radius=12
ornaments.dwellDelayMs=4000
ornaments.enable=true
ornaments.growthTickMs=250
ornaments.pillarFade=smooth-alpha
theme.borderWidth=2
theme.colors.focusBorder=#65C5BB
theme.colors.idleBorder=#495563
theme.colors.menuItemBg=#273139
theme.menu.cornerRadius=12
theme.menu.itemGap=2
theme.menu.itemInset=3
theme.preset=dark
theme.scrollbar.thumbCornerRadius=5
theme.scrollbar.trackCornerRadius=5
theme.window.cornerRadius=10
```

This is an excerpt, not a complete hand-written configuration. Default-valued ornament keys such as `defaultTheme=by-label`, `pillarLedges=windows`, and `vineSway=false` are omitted by the encoder.

## Full-scene composition

Every scheduled native frame produces a complete target from retained state. A pointer-only GPU frame may reuse a cached complete base scene, but it still renders and presents the complete target. Damage rectangles and composition revisions are scheduling and diagnostic inputs only: they do not authorize partial scene painting, partial framebuffer upload, or partial scanout. An idle frame runs no Layout, Prepaint, or Paint phase and performs no presentation.

```mermaid
flowchart LR
    State["Retained WindowedDesktop<br/>and application state"] --> Layout["Layout<br/>complete geometry, stacking,<br/>clips, and declared hitboxes"]
    Ornaments["RioOrnamentManager<br/>retained generators and quads"] --> Prepaint
    Layout --> Prepaint["Prepaint<br/>text and shared atlas, GUI cache,<br/>complete back-to-front scene"]
    Prepaint --> Paint["Paint<br/>clear or reconstruct full target,<br/>render all primitives, present once"]
    Paint --> V3D{"V3D hardware<br/>frame presented?"}
    V3D -- "yes" --> V3DOut["V3D complete target<br/>single native flip"]
    V3D -- "no" --> Mali{"Mali production display<br/>available?"}
    Mali -- "yes" --> MaliOut["Mali complete target<br/>single native flip"]
    Mali -- "no" --> CPU["CPU /dev/draw<br/>FullScenePresenter"]
```

The arrows show data and fallback direction, not independent asynchronous render paths. `Native::present_scheduled` tries V3D, then Mali, then the CPU `/dev/draw` presenter. Physical-session and environment gates can disable hardware attempts. V3D and Mali use the same `V3dDesktop` phase structure; the CPU path uses `FullScenePresenter`. The legacy damage presenter remains only as comparison/reference code.

- **Layout** computes complete window, GUI-hole, menu, sweep, pointer, stacking, clipping, and hitbox geometry.
- **Prepaint** resolves clips and hitboxes, performs text/shared-atlas and GUI-cache work, and emits the complete scene. For each window, the order is optional shadow, that window's exterior ornament quads, border, then body/client content. Higher windows and overlays occlude lower art naturally.
- **Paint** renders the complete target and presents it once. The CPU path performs complete base/overlay uploads and one complete `show`, then pointer and flush. GPU paths call their presenter once with the complete `Scene`.
- **Scheduling** uses bounded depth-one request coalescing. `FRAME_MS = 16` throttles GUI damage polling; it is not a vsync measurement or a render timer. Backend fences, display release, and vblank own presentation timing.

Per-application `R9Window` presentation is related but distinct. A Venus factory can render an application scene to `#G`, after which only a `Presentation::VenusResource` is published with `bind-gpu`. Native V3D and Mali presenters flip their own targets and never publish a V3D GPU address or Mali slot as a Venus resource ID. GPU render/resize failure can fall back to software while retaining the shared atlas.

The full-scene host oracles cover removed content, empty scenes, background, clipping, ordering, pointer-only changes, atlas eviction, recovery, and sustained scenes. One recorded protocol limitation remains: the current Venus wire copy command lacks destination offset/rectangle fields, so exact offset atlas copies need a future wire extension. Host packet evidence does not prove physical GPU pixels.

## Living window ornaments

Ornaments are opt-in procedural exterior decorations. `services.desktop.ornaments.enable` defaults to `false`; disabling clears generators, cached quads, and ornament-owned deadlines and restores classic frames.

| Theme | Generator |
|---|---|
| `moss` | Deterministic moss border growth, mushrooms, and hanging vines. Eligible vines can make a quantized ±1 px sway when `vineSway = true`. |
| `pillars` | Pixel-art columns crystallizing onto either the screen bottom or visible stationary lower-window ledges, with Bayer-dither or smooth-alpha materialization. Lower-window changes revalidate dependent pillars. |
| `serifs` | Four corner construction plates with overlapping guide, compass, and ink passes, rasterized as tapered paths. |
| `filigree` | Clothoid/Euler-spiral primary stems and counter-curling buds with an exterior occupancy grid for collision control. |

`defaultTheme = "by-label"` uses case-sensitive substring precedence: `acme`/`sam` selects serifs; `stats`/`winwatch`/`faces` selects pillars; `page`/`proof` selects filigree; everything else selects moss. A concrete theme bypasses label mapping.

### Lifecycle and idle behavior

Only visible, settled windows are eligible. Dwell expiry creates a deterministic generator whose growth is based on elapsed time, not the number of timer callbacks. `growthTickMs` controls sampling/coalescing cadence, not intrinsic growth speed or display vsync; late catch-up is bounded to 2,000 ms and 16 procedural quanta per callback.

```mermaid
stateDiagram-v2
    [*] --> Disabled
    Disabled --> Dormant: enable and eligible settled window
    Dormant --> Sweeping: move, resize, drag, or sweep
    Sweeping --> Dormant: interaction ends
    Dormant --> Growing: dwell expires and resources admitted
    Dormant --> ResourceShed: admission or budget failure
    Growing --> Mature: generator reaches maturity
    Growing --> Sweeping: interaction starts
    Mature --> Sweeping: interaction starts
    Mature --> Growing: pillar ledge environment changes
    Mature --> Mature: optional eligible vine-sway tick
    Growing --> Dormant: geometry or theme changes
    Mature --> Dormant: geometry or theme changes
    ResourceShed --> Dormant: membership or resources change
    Dormant --> Removed: hide, close, or workspace exit
    Growing --> Removed: hide, close, or workspace exit
    Mature --> Removed: hide, close, or workspace exit
    Sweeping --> Removed: hide or close
    ResourceShed --> Removed: window departs
    Removed --> Dormant: window becomes eligible again
    Dormant --> Disabled: disable
    Growing --> Disabled: disable
    Mature --> Disabled: disable
    Sweeping --> Disabled: disable
    ResourceShed --> Disabled: disable
```

`Removed` is a per-window lifecycle state; `Disabled` clears the manager globally. Move, resize, sweep/drag, label-driven theme change, hide, close, and workspace departure shed affected art in the next scheduled complete frame. Focus, terminal content, cursor changes, and restacking alone preserve generator incarnation, progress, quads, revision, and deadlines unless a pillar ledge actually changes. Live disable clears everything; a theme change starts a new dwell; pillar ledge/fade changes rebuild pillar generators at activation time; timing changes preserve progress while resetting the next sample; sway changes preserve structure and refresh only visible changes.

A mature desktop with `vineSway = false` has **no ornament-owned deadline and no ornament-only frame**. This is not a claim of zero total process wakeups: configuration, managed-seat, GUI, input, and recovery timers continue independently. Enabling sway makes only eligible visible moss vines periodic.

### Exterior geometry, input, and resource bounds

All themes produce the same backend-neutral `OrnamentQuad` representation: integer, screen-clipped rectangles with straight-alpha color. Every quad, including tapered-stroke extents, is strictly outside its owner's canonical outer rectangle. Ornaments add no hitboxes, do not enlarge opaque window footprints, do not alter `/dev/wsys` geometry or client coordinates, and leave hit tests unchanged at exterior points. CPU and V3D/Mali scenes consume the same ordered quads; no special path primitive, atlas, shader, or private presentation route is required. Ornament visual revision also invalidates pointer-only base-scene reuse.

Resource limits are hard implementation constants, not Nix tuning knobs:

| Bound | Limit |
|---|---:|
| Admitted ornamented windows | 32 |
| Generator memory per window | 2 MiB |
| Total ornament memory, including entry/quad reservations | 8 MiB |
| Occupancy grid per window / aggregate | 1 MiB / 2 MiB |
| Occupancy cells per window | 262,144 |
| Quads per window / aggregate | 4,096 / 16,384 |
| Points per window / points per stroke | 16,384 / 512 |
| Coalesced diagnostic entries | 32 |

Additional per-theme collection bounds are defined beside the shared constants in [`ornament/mod.rs`](../../sys/src/libstd_r9/examples/rio/src/ornament/mod.rs). Admission is a deterministic back-to-front pass. Overflow sheds only the affected ornament, retains no partial output or timer retry, emits bounded diagnostics, and leaves other windows and rio responsive. Resource-shed windows are reconsidered on membership or resource changes, not on an unbounded timer.

## Evidence and remaining work

The table separates implementation from the runs actually recorded in the ledgers. Host numbers are historical ledger results, not tests rerun for this documentation page.

| Area | Implementation | Host evidence | QEMU aarch64 | QEMU x86_64 | Physical | Remaining work |
|---|---|---|---|---|---|---|
| Declarative appearance | Typed Nix/Rust projection, strict v1 codec, live retained-style activation, geometry/bevels, assets | Configuration, parity, and rio test suites exist; ornament integration repeats real Nix parity | No separate current appearance run claimed here | No separate current appearance run claimed here | Not established by the cited ledgers | Record named guest and physical appearance scenarios rather than inferring them from host tests |
| Full-scene rendering | Production V3D → Mali → CPU phased presenters; complete-frame non-OPi scanout consolidation | Full-scene ledger records repeated GPUI, rio, drivers, port, build, and oracle checks | **Pass:** `virt` 2D full-frame gate and QMP screendump | q35 run skipped on Darwin; needs x86_64-linux venue | V3D, Venus, VOP2/HDMI, and Mali pixel/vblank/release evidence pending | Execute q35 and physical gates; extend Venus copy addressing if exact offset uploads are required |
| Ornaments | Four generators, manager, CPU/V3D/Mali scene adapters, scheduler, resource shedding | Ledger records 571 rio tests and 173 GPUI tests twice, plus stress/resource oracles | Gate and verifier wired and host-checked; **not executed** | Gate and verifier wired and host-checked; **not executed** | Orange Pi CPU/VOP2 and Mali pending; V3D scope-pending | Run `boot-r9-ornaments-a64` and `boot-r9-ornaments-x64`, then authorized board gates |

Production Mali remains **fail-closed** on Orange Pi 5 Pro because no production `MaliDisplayBackend` with display-release ownership is published. Mali mocks prove scene/job semantics only and cannot satisfy a physical presentation claim. RK3588S has no VideoCore/V3D path; physical V3D validation needs a suitable explicitly authorized venue, and Raspberry Pi hardware remains out of scope without an owner decision.

Primary evidence and implementation references:

- [Full-scene verification ledger](../rio-gpui-full-scene/VERIFICATION.md)
- [Ornament verification ledger](../rio-living-window-ornaments/VERIFICATION.md)
- [Desktop configuration contract](../../sys/src/lib/r9-desktop-config/CONTRACT.md)
- [Native rio frame phases](../../sys/src/libstd_r9/examples/rio/src/frame_phases.rs)
- [GPUI frame pipeline](../../sys/src/lib/r9-gpui/src/frame.rs)
- [Ornament manager](../../sys/src/libstd_r9/examples/rio/src/ornament/manager.rs)
