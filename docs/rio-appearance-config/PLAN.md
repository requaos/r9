# Rio appearance configuration: rounded geometry and beveled chrome

- **Status:** implementation plan
- **Written:** 2026-12-23
- **Baseline when written:** `main` at `2cee0d2c`
- **Execution target:** Linux agent host, using `HANDOFF.md` in this directory
- **Public option root:** `services.desktop.theme`

## 1. Goal

Extend r9's declarative desktop configuration so rio can render:

1. Configurable window border thickness and focused/idle border colors.
2. Window corners ranging from square to rounded, including strongly rounded forms.
3. Optional flat or "modern 3D" window borders. The public configuration calls this effect a **bevel**: a highlight on the top/left and a shadow on the bottom/right derived from the border color.
4. Configurable menu colors, independent outer-menu and menu-item corner radii, and raised menu items with configurable bevel thickness.
5. Menu layouts ranging from a conventional compact menu to a separated stack of rounded pills.
6. Independently configurable scrollbar track and thumb rounding.
7. Tested modern example configurations while retaining classic Plan 9 appearance as the default.

This must be implemented through the existing declarative configuration pipeline, not as a rio-only environment variable or a second configuration system:

```text
configuration.nix
  -> host Nix module / Rust r9-nixcfg (identical schema and validation)
  -> canonical normalized spec and generation digest
  -> svc/desktop.cfg
  -> r9-desktop-config decode / validate / resolve
  -> live rio style snapshot
  -> software, wsys, and V3D/GPUI rendering plus hit testing
```

## 2. Existing capabilities to retain

Do not duplicate or rename these public options in this work:

| Capability | Existing option |
|---|---|
| Window border width | `services.desktop.theme.borderWidth`, default `4`, range `0…16` |
| Focused border color | `services.desktop.theme.colors.focusBorder` |
| Idle border color | `services.desktop.theme.colors.idleBorder` |
| Menu container color | `services.desktop.theme.colors.menuBg` |
| Menu outer border color | `services.desktop.theme.colors.menuBorder` |
| Hovered item color | `services.desktop.theme.colors.menuHover` |
| Normal/hovered item text | `services.desktop.theme.colors.menuText` / `menuHoverText` |
| Scroll track, thumb, and rule colors | `scrollBg`, `scrollThumb`, `scrollRule` |

A single border color for both states is expressed by setting both roles to the same value. Keep the existing palette presets and their current values unchanged.

## 3. Public option contract

Add the following options under `services.desktop.theme`:

```nix
services.desktop.theme = {
  # Existing:
  borderWidth = 4;

  window = {
    cornerRadius = 0;
    bevel.enable = false;
  };

  menu = {
    cornerRadius = 0;
    itemCornerRadius = 0;
    itemGap = 0;
    itemInset = 0;

    itemBevel = {
      enable = false;
      thickness = 1;
    };
  };

  scrollbar = {
    trackCornerRadius = 0;
    thumbCornerRadius = 0;
  };

  colors = {
    # Existing roles omitted here.

    # Null follows the resolved menuBg.
    menuItemBg = null;
  };
};
```

### 3.1 Types, defaults, and ranges

| Option | Nix type | Default | Accepted values |
|---|---|---:|---|
| `window.cornerRadius` | int | `0` | `0…256` px |
| `window.bevel.enable` | bool | `false` | boolean |
| `menu.cornerRadius` | int | `0` | `0…64` px |
| `menu.itemCornerRadius` | int | `0` | `0…32` px |
| `menu.itemGap` | int | `0` | `0…16` px |
| `menu.itemInset` | int | `0` | `0…16` px |
| `menu.itemBevel.enable` | bool | `false` | boolean |
| `menu.itemBevel.thickness` | int | `1` | `1…8` px |
| `scrollbar.trackCornerRadius` | int | `0` | `0…32` px |
| `scrollbar.thumbCornerRadius` | int | `0` | `0…32` px |
| `colors.menuItemBg` | null or string | `null` | existing `#RRGGBB` / `#RRGGBBAA` color grammar |

Use signed integers at the raw validation boundary, as the existing desktop contract does, and convert only after range checks.

Add deterministic coded validation in both evaluators. Unless an existing code is clearly the better match, use:

- `E_DESKTOP_RADIUS` for an out-of-range window, menu, item, track, or thumb radius.
- `E_DESKTOP_MENU_LAYOUT` for an out-of-range `itemGap` or `itemInset`.
- `E_DESKTOP_BEVEL` for an out-of-range item bevel thickness.
- `E_DESKTOP_BORDER` when `window.bevel.enable = true` and `borderWidth < 2`, with the error path `theme.borderWidth` and a message explaining that a window bevel needs at least two pixels.

Place the new theme geometry checks immediately after the existing `theme.borderWidth` check and before drop-shadow checks. Preserve the relative order of every existing check. Add `menuItemBg` to color validation beside the other menu roles without changing the relative order of existing color roles.

### 3.2 Why item gap and inset are included

Rounding adjacent rows alone does not produce a stack of pills. `itemGap` creates actual space between item paint/hit rectangles, and `itemInset` pulls those rectangles in from the menu's inner sides. Both default to zero so the existing compact menu layout remains unchanged.

Do not add item height, menu width, font, pressed-state animation, or general menu padding options in this phase. Those are separate design decisions.

## 4. Geometry and rendering semantics

### 4.1 Radius clamping

All radii are requested pixel radii. At render/layout time, clamp each to its rectangle:

```text
effectiveRadius = min(configuredRadius, floor(width / 2), floor(height / 2))
```

This gives the following behavior:

- `0` is square.
- Small values produce subtle rounding.
- A menu item radius of at least half the item height produces a pill. With the current 22 px item height, `11` is sufficient.
- A thumb radius of at least half its smaller dimension produces a pill.
- Tiny windows, menus, items, and thumbs remain well-formed.

For windows, derive the inner/content radius from the outer radius and border width:

```text
innerRadius = max(effectiveOuterRadius - borderWidth, 0)
```

Clip the window body/client presentation to that inner shape. A borderless window with a nonzero radius must still have its body clipped. The client's published rectangle remains the existing inner rectangle; rounding is compositor geometry, not a change to the wsys publication protocol.

### 4.2 Window bevel

When `window.bevel.enable` is false, paint the existing flat border, now clipped to the configured outer/inner radii.

When enabled:

- Derive the bevel independently from the resolved `focusBorder` or `idleBorder`.
- Paint a one-pixel highlight on the top and left edges, following rounded arcs.
- Paint a one-pixel shadow on the bottom and right edges, following rounded arcs.
- Fill the remaining border thickness with the base color.
- Preserve source alpha when deriving colors.

Use a deterministic initial derivation of 35% toward white for highlight and 35% toward black for shadow, with explicitly tested rounding. Do not add public highlight/shadow color roles in this phase.

This effect is distinct from `effects.dropShadow`: bevel describes the border surface; drop shadow is cast onto the desktop. Existing drop shadows must follow the rounded outer window/menu shape rather than remaining rectangular.

### 4.3 Menu colors and item bevel

Resolve colors as follows:

| Surface/state | Color source |
|---|---|
| Menu container | `menuBg` |
| Menu outer border | `menuBorder` |
| Normal item face | `menuItemBg` when non-null, otherwise resolved `menuBg` |
| Hovered item face | `menuHover` |
| Normal item text | `menuText` |
| Hovered item text | `menuHoverText` |

Add `menuItemBg` to preset tables with the same value as each preset's `menuBg`, and add inheritance from the resolved `menuBg` when the override is null. This preserves all existing palettes and makes a `menuBg` override propagate to normal items unless `menuItemBg` is explicitly set.

For flat items, retain current behavior: normal items need no distinct fill when their face equals the menu background; hovered items use `menuHover`.

For beveled items:

- Derive highlight and shadow from the current normal/hovered item face using the same color algorithm as window bevels.
- Use `itemBevel.thickness` pixels on each appropriate edge instead of the window's fixed one pixel.
- Keep the button raised on hover; do not add pressed/inverted behavior in this phase.
- Clip face, bevel, and hover treatment to `itemCornerRadius`.

The outer menu radius and item radius are independent. A rounded menu may contain square items, and a square menu may contain pills.

### 4.4 Menu layout and hit testing

Replace divergent uses of the current menu constants and ad hoc row calculations with one resolved menu layout used by:

- Menu placement and screen clamping.
- Outer rectangle calculation.
- Item paint rectangles and text placement.
- Hover lookup and activation.
- GUI occlusion/publication clipping.
- Damage rectangles and shadow extents.

`itemGap` is vertical space between item rectangles, not extra clickable row area. `itemInset` is the horizontal inset from the menu interior. Pointer positions in gaps or outside the inset item shape must not hover or activate an item. Rounded item corners should follow the same shape hit-testing rule as their paint geometry.

### 4.5 Scrollbars

Apply `trackCornerRadius` to the scroll track and `thumbCornerRadius` to the thumb. Keep `scrollRule` as the existing square one-pixel separator. Track interaction may continue to use the full scroll-strip rectangle for usability; thumb rounding must not alter scroll calculations, thumb sizing, or wheel behavior.

### 4.6 Window hit testing and damage

Transparent pixels outside a rounded window's outer shape must not grab, move, resize, focus, or raise that window. Preserve usable resize targets by deriving corner grab regions from the existing border/grab policy and the rounded shape, rather than making the entire transparent corner bounding box interactive.

Rounded geometry must be reflected in occlusion and damage calculations. Radius changes applied through live reload must redraw all affected old and new extents without restarting rio or losing windows, focus, shells, or Z-order.

## 5. Configuration and wire compatibility

The classic defaults are:

```text
borderWidth = 4
all corner radii = 0
window bevel = false
menu item bevel = false
menu item bevel thickness = 1 (latent only)
menu itemGap = 0
menu itemInset = 0
menuItemBg = null -> menuBg
scrollbar track/thumb radii = 0
```

These defaults must be pixel-for-pixel classic Plan 9 on every renderer.

Amend `sys/src/lib/r9-desktop-config/CONTRACT.md` and keep wire `version=1`. Add these optional keys:

```text
theme.window.cornerRadius
theme.window.bevel.enable
theme.menu.cornerRadius
theme.menu.itemCornerRadius
theme.menu.itemGap
theme.menu.itemInset
theme.menu.itemBevel.enable
theme.menu.itemBevel.thickness
theme.scrollbar.trackCornerRadius
theme.scrollbar.thumbCornerRadius
theme.colors.menuItemBg
```

For each new scalar, absence means its classic default. The encoder should omit a new scalar when it has its default value; `menuItemBg` is omitted when null. This follows the optional-key precedent of `input.scroll.wheel.enable` and provides two compatibility properties:

1. Existing classic `desktop.cfg` fixtures remain byte-identical.
2. An older rio that rejects unknown keys can still consume a newly generated classic configuration.

A configuration using any non-default appearance feature requires the new rio, as expected. Unknown-key and duplicate-key handling remains strict for keys outside the amended contract.

Keep raw spellings through validated settings and canonical JSON. Resolve color inheritance and effective style only in `r9-desktop-config::resolve`. Do not create a competing desktop configuration type in rio or r9-nixcfg.

## 6. Implementation sequence

### Phase A — Contract, schema, and parity

1. Re-ground this plan against the executing checkout; record any drift before changing code.
2. Extend `RawDesktopSettings`, validated settings, resolved style specifications, defaults, color roles, validation, codec, and resolution in `sys/src/lib/r9-desktop-config/`.
3. Extend the Rust option schema and typed projection in `sys/src/lib/r9-nixcfg/src/schema/desktop_apps.rs` and any required merge/emission/audit tables.
4. Extend `nix/modules/r9/desktop-apps.nix` with identical options, defaults, types, checks, codes, paths, and check order.
5. Add positive fixtures for classic defaults, all new values, both modern examples, and architecture-independent canonical output.
6. Add negative fixtures for every new range, wrong Nix types, unknown keys, and the window bevel/border-width cross-check.
7. Prove old classic wire fixtures byte-identical and prove optional-key decoding supplies defaults.
8. Update `CONTRACT.md`, `docs/r9-nix-options-reference.md` through its normal generation process, and the option audit.

**Phase A exit:** `r9-desktop-config`, `r9-nixcfg`, host Nix evaluation, and `tools/nixcfg-parity` are green with exact Nix/Rust parity on both architectures.

### Phase B — Shared rio geometry and software rendering

1. Extend the resolved rio theme/style snapshot without changing `Theme::classic()` behavior.
2. Add reusable rounded-rectangle fill/border/clip and bevel operations with deterministic pixel semantics.
3. Make window geometry radius-aware while preserving all classic geometry results.
4. Implement rounded window borders/bodies, window bevels, rounded scroll track/thumb, and rounded drop shadows.
5. Introduce the single menu layout described in §4.4 and implement menu/item rounding, item faces, gaps, insets, and bevels.
6. Update software hit testing, occlusion, and damage in the same change as painting so visuals and interaction cannot drift.
7. Add focused unit/golden tests for radius zero, clamping, inner-radius derivation, bevel orientation, derived colors, menu gaps, rounded hit testing, and live style replacement.

**Phase B exit:** classic software output is pixel-identical; modern software rendering and interaction tests pass.

### Phase C — wsys and V3D/GPUI paths

1. Update `wsys.rs` window decoration paths so initial/native decorations use the same resolved geometry and colors.
2. Update `desktop/v3d_present.rs` to emit rounded quads/shapes and bevel primitives with the same semantics as software rendering. `r9-gpui::scene::Quad` already carries corner radii and border widths; use those capabilities rather than introducing a conflicting scene type.
3. Ensure V3D menu layout, client clipping, scrollbars, shadows, occlusion, and damage match the software model.
4. Check any other rio/GPUI chrome consumer of `Theme` or `ResolvedDesktop` and either convert it or document why it is outside this phase.
5. Add cross-renderer semantic tests. Where pixel goldens are practical, use the same expected geometry on both paths; otherwise test emitted scene primitives against software layout.

**Phase C exit:** no renderer remains hard-coded to square borders/menus/thumbs or flat-only chrome; classic output remains unchanged.

### Phase D — Examples, documentation, and live evidence

Add these complete, tested example modules:

- `docs/examples/desktop-modern.nix`: sleek dark, thin flat window borders, rounded windows/menu, square menu items, rounded scrollbar, optional soft drop shadow.
- `docs/examples/desktop-modern-3d.nix`: thicker beveled window borders, rounded menu, separated pill items with a 2 px bevel, and rounded scrollbar.

Use the configurations in §7 as the baseline. Update `docs/r9-desktop-customization.md` with the new option reference, radius/bevel semantics, compatibility rules, and links to both examples.

Run a live desktop configuration switch and rollback demonstrating:

- Classic -> modern flat -> modern 3D pills -> classic.
- No rio restart and no loss of shell processes, focus, windows, or Z-order.
- Correct rendering and hit testing at rounded window corners and menu gaps.
- Scroll behavior unchanged.
- Classic appearance restored exactly after rollback.

Capture evidence under the existing untracked gate/evidence location; do not commit generated screenshots or build output unless the repository already has a specific tracked-fixture convention for them.

## 7. Example configurations

### 7.1 Sleek modern, mostly flat

```nix
services.desktop = {
  enable = true;

  theme = {
    preset = "dark";
    borderWidth = 2;

    window = {
      cornerRadius = 10;
      bevel.enable = false;
    };

    menu = {
      cornerRadius = 12;
      itemCornerRadius = 0;
      itemGap = 2;
      itemInset = 3;
      itemBevel.enable = false;
    };

    scrollbar = {
      trackCornerRadius = 5;
      thumbCornerRadius = 5;
    };

    colors = {
      focusBorder = "#65C5BB";
      idleBorder = "#495563";
      menuBg = "#1B232B";
      menuBorder = "#3D515B";
      menuItemBg = "#273139";
      menuHover = "#28665F";
      menuText = "#E8EDF2";
      menuHoverText = "#FFFFFF";
      scrollBg = "#273139";
      scrollThumb = "#8297AB";
      scrollRule = "#566578";
    };
  };

  effects.dropShadow = {
    enable = true;
    offsetX = 0;
    offsetY = 5;
    radius = 12;
    opacity = 30;
  };
};
```

### 7.2 Modern beveled stack of pills

```nix
services.desktop = {
  enable = true;

  theme = {
    preset = "dark";
    borderWidth = 4;

    window = {
      cornerRadius = 12;
      bevel.enable = true;
    };

    menu = {
      cornerRadius = 14;
      itemCornerRadius = 11;
      itemGap = 4;
      itemInset = 5;
      itemBevel = {
        enable = true;
        thickness = 2;
      };
    };

    scrollbar = {
      trackCornerRadius = 6;
      thumbCornerRadius = 6;
    };

    colors = {
      focusBorder = "#65C5BB";
      idleBorder = "#495563";
      menuBg = "#182129";
      menuBorder = "#65C5BB";
      menuItemBg = "#303D47";
      menuHover = "#34766E";
      menuText = "#E8EDF2";
      menuHoverText = "#FFFFFF";
      scrollBg = "#273139";
      scrollThumb = "#8297AB";
      scrollRule = "#566578";
    };
  };
};
```

These are examples, not new palette presets. Existing presets define colors; these examples also deliberately choose geometry and effects.

## 8. Primary file map

Re-ground this list before editing; it describes the baseline, not permission to bypass current ownership or generated-file workflows.

| Area | Baseline paths |
|---|---|
| Host Nix options/assertions | `nix/modules/r9/desktop-apps.nix` |
| Rust Nix schema/projection | `sys/src/lib/r9-nixcfg/src/schema/desktop_apps.rs` and related tests/audits |
| Shared desktop contract | `sys/src/lib/r9-desktop-config/{CONTRACT.md,src,tests,fixtures}` |
| Nix parity | `tools/nixcfg-parity/`, `gates/nixcfg/` |
| Rio resolved theme | `sys/src/libstd_r9/examples/rio/src/theme.rs` |
| Window geometry | `sys/src/libstd_r9/examples/rio/src/geometry.rs` |
| Menu/window state and software painting | `sys/src/libstd_r9/examples/rio/src/desktop.rs` |
| Software canvas and shadows | `sys/src/libstd_r9/examples/rio/src/effects.rs` |
| Native wsys decorations | `sys/src/libstd_r9/examples/rio/src/wsys.rs` |
| V3D scene emission | `sys/src/libstd_r9/examples/rio/src/desktop/v3d_present.rs` |
| Existing GPUI rounded quad support | `sys/src/lib/r9-gpui/src/scene.rs` and presenters |
| Operator/reference documentation | `docs/r9-desktop-customization.md`, `docs/r9-nix-options-reference.md` |
| New examples | `docs/examples/desktop-modern.nix`, `docs/examples/desktop-modern-3d.nix` |

## 9. Verification matrix

At minimum, cover:

### Contract and parity

- Every new option at minimum, maximum, and a representative interior value.
- Negative one and maximum-plus-one for every ranged integer.
- Wrong Nix types and unknown keys.
- Window bevel with border widths 0 and 1 rejected; width 2 accepted.
- `menuItemBg` null inheritance and explicit override in every preset.
- Optional wire keys absent, present at non-default values, duplicated, and malformed.
- Existing classic configuration bytes and classic generation behavior unchanged.
- Exact host-Nix/Rust normalized JSON and first-error parity on x86_64 and aarch64.

### Geometry and rendering

- Radius 0 produces classic pixels.
- Radius clamping on tiny/wide/short rectangles.
- Inner radius after border subtraction, including borderless windows.
- Focused and idle bevels use their own base colors.
- Highlight is top/left and shadow is bottom/right, including arcs.
- Item bevel thickness 1 and 8; normal and hover faces derive separately.
- Outer menu radius independent of item radius.
- Pill items with gaps do not hover/activate in gaps or transparent corners.
- Rounded windows do not receive input in transparent outer corners.
- Scroll thumb size/position and wheel behavior are unchanged.
- Drop shadows, occlusion, and damage follow rounded shapes.
- Live style changes repaint old and new extents correctly.

### Regression and live checks

Run the affected crates' tests and clippy, the full parity runner, and relevant repository checks. Baseline commands to adapt to the current tree include:

```sh
cargo test -p r9-desktop-config
cargo test -p r9-nixcfg
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml
cargo clippy -p r9-desktop-config --all-targets
cargo clippy -p r9-nixcfg --all-targets
cargo clippy --manifest-path tools/nixcfg-parity/Cargo.toml --all-targets
cargo clippy --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml --all-targets
cargo xtask check
cargo xtask test
nix flake check --no-build
```

Build rio for the supported desktop architectures using the repository's current `cargo xtask std` invocation. Run the relevant live desktop gate twice consecutively on the Linux host, with actual captures/input evidence; serial-only or `R9_DISPLAY=none` output is not visual evidence.

Record any pre-existing failure with a control run and do not claim it as caused or fixed by this work without evidence.

## 10. Acceptance criteria

The work is complete when:

1. All options in §3 are available with identical behavior in both evaluators.
2. The wire amendment is backward-compatible for classic configurations and covered by contract tests.
3. Every requested appearance can be produced through Nix alone.
4. Window/menu/item/scrollbar rounding and bevels work on all rio render paths, with matching interaction geometry.
5. Default classic Plan 9 output is pixel-for-pixel unchanged.
6. Both modern examples are accepted by both evaluators and shown in live desktop evidence.
7. Live switch and rollback preserve the rio session and restore classic appearance.
8. Required host, parity, renderer, cross-build, and live checks pass twice, with evidence and commit hashes recorded.
9. Documentation and the frozen contract describe the final implemented behavior, with no stale option tables or contradictory semantics.

## 11. Explicit non-goals

- Replacing the existing `services.desktop` configuration pipeline.
- Renaming or moving existing border/color options.
- New palette presets named `modern` or `modern-3d`.
- Configurable bevel highlight/shadow colors or intensity.
- Menu animation, pressed-state inversion, transparency blur, or compositor-wide redesign.
- Menu width, item height, font, or general padding customization.
- Changing wsys publication, scroll, mouse, or window-management protocols.
- Changing existing Plan 9 palette values or making modern appearance the default.
