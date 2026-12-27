# r9-desktop-config — frozen v1 contract

Source of truth for every consumer (r9-nixcfg, r9-rebuild, rio, host Nix parity).
Design: `docs/r9-declarative-desktop-plan.md` §2, §3.2, §5. Do not add a competing
`DesktopConfig`, `Color`, `FontConfig`, `MouseBinding` or codec anywhere else.

## Layers

| Layer | Type | Who builds it | Who reads it |
|---|---|---|---|
| Raw option values | `RawDesktopSettings` (+ `Default` = design defaults) | r9-nixcfg typed projection | `validate` |
| Validated, raw spellings kept | `DesktopSettings` | `validate` / `codec::decode` | canonical JSON, emitter, `codec::encode` |
| Runtime-resolved | `ResolvedDesktop` | `resolve` | rio and shared `r9-gpui` consumers (`Theme`, `ThemeWatcher`, `UiFont`/`TextPainter`) |
| Whole file | `DesktopFile { launch: LaunchMeta, settings }` | r9-rebuild / rio | — |

Raw spellings (`"fill"`, `"#18252d"`, binding strings, `"page"`) survive through
`DesktopSettings` so canonical JSON and `desktop.cfg` keep them; aliases, colour
bytes and binding masks are produced only by `resolve`.

## Validation order (first failure wins, identical to Nix assertion order)

Checks run exactly in this order; the first failing row is the only error
reported. Ranges are inclusive and checked on the signed value before any
unsigned conversion. `<path>` is the `DesktopError.path` string.

| # | `<path>` | Check | Code (`E_DESKTOP_*`) |
|---|---|---|---|
| 1 | `background.image` | if non-null: guest path (below) | `PATH` |
| 2 | `background.fit` | ∈ {cover, fill, contain, fit, stretch, center, tile} | `FIT` |
| 3 | `background.color` | if non-null: colour (below) | `COLOR` |
| 4 | `theme.preset` | ∈ {plan9-classic, dark, light} | `PRESET` |
| 5 | `theme.colors.<role>` | each non-null role in `ColorRole::ALL` order: colour | `COLOR` |
| 6 | `theme.borderWidth` | 0…16 | `BORDER` |
| 6a | `theme.window.cornerRadius` | 0…256 | `RADIUS` |
| 6b | `theme.menu.cornerRadius` | 0…64 | `RADIUS` |
| 6c | `theme.menu.itemCornerRadius` | 0…32 | `RADIUS` |
| 6d | `theme.menu.itemGap` | 0…16 | `MENU_LAYOUT` |
| 6e | `theme.menu.itemInset` | 0…16 | `MENU_LAYOUT` |
| 6f | `theme.menu.itemBevel.thickness` | 1…8 | `BEVEL` |
| 6g | `theme.scrollbar.trackCornerRadius` | 0…32 | `RADIUS` |
| 6h | `theme.scrollbar.thumbCornerRadius` | 0…32 | `RADIUS` |
| 6i | `theme.borderWidth` | when `theme.window.bevel.enable = true`, `borderWidth >= 2` | `BORDER` |
| 7 | `effects.dropShadow.offsetX`, then `.offsetY` | −128…128 | `SHADOW` |
| 8 | `effects.dropShadow.radius`, then `.spread` | 0…64, 0…32 | `SHADOW` |
| 9 | `effects.dropShadow.color` | colour | `COLOR` |
| 10 | `effects.dropShadow.opacity` | 0…100 | `OPACITY` |
| 11 | `effects.windowOpacity.focused`, then `.unfocused` | 0…100 | `OPACITY` |
| 12 | `shell.font.source` | ∈ {builtin, plan9} | `FONT_SOURCE` |
| 13 | `shell.font.family` | == `mono` | `FONT_SOURCE` |
| 14 | `shell.font.path` | if non-null: guest path | `PATH` |
| 15 | `shell.font.path` | source builtin ⇒ path null | `FONT_SOURCE` |
| 16 | `shell.font.path` | source plan9 ⇒ path non-null | `FONT_SOURCE` |
| 17 | `shell.font.path` | source plan9 ⇒ path ends with `.font` | `PATH` |
| 18 | `shell.font.scale`, `.size`, `.lineSpacing`, `.padding` | 1…6; 0 or 6…96; 0…32; 0…32 | `FONT_METRICS` |
| 19 | `shell.font.weight` | ∈ {normal, bold} | `FONT_WEIGHT` |
| 20 | `input.mouse.bindings[i]` | each index in list order: binding grammar | `BINDING` |
| 21 | `input.mouse.bindings[j]` | smallest `j` whose trigger equals an earlier entry's (identical strings and alias spellings of one target count) | `BINDING_CONFLICT` |
| 22 | `input.mouse.bindings` | length ≤ 112 (unreachable after row 21; kept for parity) | `BINDING` |
| 23 | `input.mouse.chordWindowMs`, then `.chordSlopPx` | 0…250, 0…32 | `CHORD_TIMING` |
| 24 | `input.scroll.linesPerStep` | `Int` ≥ 1 (any positive i64), or `Str` exactly `page` | `SCROLL` |
| 24a | `ornaments.dwellDelayMs`, then `ornaments.growthTickMs` | 0…3600000, then 10…2000 | `ORNAMENT_TIMING` |
| 24b | `ornaments.defaultTheme` | ∈ {moss, pillars, serifs, filigree, by-label} | `ORNAMENT_THEME` |
| 24c | `ornaments.pillarLedges`, then `ornaments.pillarFade` | `windows` or `screen-bottom`; then `bayer-dither` or `smooth-alpha` | `ORNAMENT_PILLAR` |

`input.scroll.wheel.enable` (amendment below) is a plain bool with no row: it
cannot fail validation. The ornament booleans (amendment 2026-12-26) likewise
have no row and cannot fail validation.

* **Colour:** `#` + exactly 6 or 8 ASCII hex digits, either case, alpha last,
  implicit `FF` (`ColorValue::parse`). The raw spelling is kept.
* **Guest path** (`validate_guest_path`): starts with `/`; 2…1024 UTF-8 bytes;
  no byte < 0x20 or 0x7F; no empty component (no `//`, no trailing `/`); no
  `.` or `..` component (`.b`, `..b`, `b.` are fine). No host coercion.
* **Binding grammar** (`MouseBinding::parse`): split on the first `=`; missing
  ⇒ `MissingEquals`. Empty trigger ⇒ `NoButton`. Trigger tokens split on `+`
  from `ctrl alt shift meta left middle right` in that order; target either a
  whole alias (`middle`/`exec`=2, `plumb`=4, `cut`/`snarf`=1+2, `paste`=1+3)
  or tokens from `button1 button2 button3` in that order. Per token, left to
  right: wheel token (`wheel`, `wheelup`, `wheeldown`, `wheelleft`,
  `wheelright`, `scroll`, `scrollup`, `scrolldown`, `button4`, `button5`) ⇒
  `WheelToken`; unknown (incl. empty, uppercase, whitespace, alias mixed with
  tokens) ⇒ `UnknownToken`; repeated ⇒ `RepeatedToken`; out of order ⇒
  `NonCanonicalOrder`. Then a trigger with no button ⇒ `NoButton`; empty
  target ⇒ `EmptyTarget`. The trigger side is fully checked before the target.
  `Trigger::ALL` is the 112-element finite set (16 modifier subsets × 7 button
  subsets); `Trigger`'s `Display` and `Buttons::target_string` give canonical text.

`DesktopError::code()` returns the bare `E_DESKTOP_*` string; the `path` field is
the dotted camelCase option path relative to `services.desktop` with `[i]` for
list indices.

## Resolution (`resolve`)

Palette: preset table → each non-null `theme.colors` role → `background.color`
(desktop role only). A translucent desktop is flattened with
`Rgba::over_opaque` over the **preset's** desktop colour. Null
`windowBgUnfocused`/`cursor` copy the resolved `windowBg`/`windowFg` (so an
override of the parent propagates). Other roles keep their alpha. Shadow:
`None` unless enabled and `(color.a × opacity + 50) / 100 > 0`, which becomes the
colour alpha. Fit aliases collapse (`fill`→`cover`, `fit`→`contain`). Bindings
stay in list order.

## Wire (`svc/desktop.cfg`, v1)

```
version=1
vdbar=true
workspaces=4
autolaunch=acme            (repeated, list order; omitted when empty)
background.fit=cover       (then every non-null scalar, keys sorted bytewise)
...
input.mouse.bindings=ctrl+right=button2   (repeated, list order, after the sorted scalars)
```
Encoding (byte-exact; fixtures in `fixtures/`):

* `version=1`, `vdbar=true|false`, `workspaces=<u32>`, one `autolaunch=` per
  entry, then every non-null scalar leaf sorted bytewise by key, then one
  `input.mouse.bindings=` per entry in list order. Every line ends in LF.
* Keys are dotted camelCase paths relative to `services.desktop`: `background.{color,fit,image}`,
  `effects.dropShadow.{color,enable,offsetX,offsetY,opacity,radius,spread}`,
  `effects.windowOpacity.{focused,unfocused}`, `input.mouse.{chordSlopPx,chordWindowMs}`,
  `input.scroll.{followsPointer,invert,linesPerStep}`, `input.scroll.wheel.enable`
  (optional, see the amendment),
  `ornaments.{defaultTheme,dwellDelayMs,enable,growthTickMs,pillarFade,pillarLedges,vineSway}`
  (all optional, see amendment 2026-12-26),
  `shell.font.{antialias,family,lineSpacing,padding,path,scale,size,source,weight}`,
  `theme.borderWidth`, `theme.colors.<role>`, `theme.menu.{cornerRadius,itemBevel.enable,itemBevel.thickness,itemCornerRadius,itemGap,itemInset}`,
  `theme.preset`, `theme.scrollbar.{thumbCornerRadius,trackCornerRadius}`,
  `theme.window.{bevel.enable,cornerRadius}`. Null leaves
  (`background.image`, `background.color`, `shell.font.path`, unset colours)
  are omitted; an empty list emits no lines. New appearance scalars (amendment
  2026-12-23) are also omitted at their classic defaults; `theme.colors.menuItemBg`
  is omitted when null.
* Booleans `true`/`false`; integers base-10 with optional `-`, no `+`, no
  leading zeros, no `-0`; `linesPerStep` is the integer or the literal `page`.
* String values (including `autolaunch`, bindings and colours) keep the raw
  spelling and escape `%`, every byte < 0x20 and 0x7F as uppercase `%HH`.
  Nothing else is escaped (`#`, `=`, non-ASCII are data).
* Settings are re-validated on encode (`Invalid`); output > 65536 bytes is
  `TooLarge` (exactly 65536 is accepted).
* `legacy: true` encodes the exact pre-v1 form `vdbar=…\nworkspaces=…\n` plus
  raw `autolaunch=…\n` lines, and requires default settings
  (`LegacyCustomized`) and no control bytes in launch names (`BadValue`).

Decoding:

1. > 65536 bytes ⇒ `TooLarge`; not UTF-8 ⇒ `InvalidUtf8`; any CR ⇒
   `CarriageReturn`. A missing final LF is tolerated.
2. First line `version=<v>`: `v` must be exactly `1` (`UnsupportedVersion`).
   Otherwise the file is headerless legacy.
3. Each line splits on the first `=` (`MissingEquals`, including empty lines).
   Line order is not enforced except that list entries keep their order.
4. v1: unknown key (including a bad `theme.colors.<role>`) ⇒ `UnknownKey`;
   repeated `version`/`vdbar`/`workspaces`/scalar ⇒ `DuplicateKey`; malformed
   bool/int/u32 or an unescaped control byte ⇒ `BadValue`; `%` not followed by
   two uppercase hex digits encoding a byte that must be escaped ⇒ `BadEscape`.
5. Missing `vdbar`, then `workspaces`, then the first missing non-null scalar
   in sorted key order ⇒ `MissingKey`. `input.scroll.wheel.enable` is exempt
   (absent means `true`); the 2026-12-26 ornament scalars are exempt (absent
   means their defaults).
6. The resulting `RawDesktopSettings` must pass `validate` (`Invalid`).
7. Legacy: only `vdbar`, `workspaces`, `autolaunch` (values raw, not
   unescaped; control bytes ⇒ `BadValue`); settings = defaults; `legacy = true`.

## Amendment 2026-12-17: `input.scroll.wheel.enable` (owner-approved)

One optional key is added to v1; `version` stays `1`.

* Option: `services.desktop.input.scroll.wheel.enable`, bool, default `true`.
  Raw `scroll_wheel_enable`, validated `Scroll::wheel_enable`, resolved
  `InputSpec::wheel_enable`. `false`: rio's pointer mapper drops every wheel
  detent (bits 8/16) from both the mousex and the legacy `/dev/mouse` source
  before routing, so no window, console or client scrolls; it is applied live
  with the rest of `input` on activation.
* Wire: omitted when `true`; `input.scroll.wheel.enable=false` when `false`, in
  its sorted place (after `input.scroll.linesPerStep`). Every file written
  before the amendment, and every fixture here, is byte-identical and still
  decodes. An explicit `=true` decodes to the default and re-encodes as
  omission; a repeat is `DuplicateKey`, a non-bool `BadValue`.
* A decoder from before the amendment rejects the key as `UnknownKey` (rio
  then keeps its last good configuration). That is accepted because rio and
  r9-rebuild ship in one image, so a writer never runs ahead of its reader.

## Amendment 2026-12-19: `shell.font.source = "ttf"`, `shell.font.fallbackPaths`, `shell.trueColor` (owner-approved)

`version` stays `1`. Every existing fixture remains byte-identical and decodes.

* `shell.font.source` additionally accepts `"ttf"` (`FontSource::Ttf`).
* `shell.font.path` for `"ttf"`: required non-null guest path ending in
  `.ttf` or `.otf`; missing path is `FONT_SOURCE`, wrong suffix is `PATH`.
  `"plan9"` still requires `.font`; `"builtin"` still requires null.
* `shell.font.fallbackPaths`: ordered list of at most 8 guest paths, each
  ending in `.ttf` or `.otf`. Raw `font_fallback_paths`, validated
  `ShellFont::fallback_paths`, resolved `FontSpec::Ttf::fallback_paths`.
  Length > 8 is `PATH` at `shell.font.fallbackPaths`; an invalid element is
  `PATH` at `shell.font.fallbackPaths[i]`.
* `shell.trueColor`: bool, default `true`. Raw `true_color`, validated
  `Shell::true_color`, resolved `ResolvedDesktop::true_color`. No invariant.
* Wire: `shell.trueColor` omitted when `true`, `shell.trueColor=false` when
  `false` in its sorted scalar place; `shell.font.fallbackPaths=<path>`
  repeated in list order after `input.mouse.bindings` lines (omitted when
  empty). An explicit `shell.trueColor=true` decodes to the default and
  re-encodes as omission; a repeat is `DuplicateKey`, a non-bool `BadValue`.
  Legacy (headerless) files reject the new keys as `UnknownKey`.
* Until `r9-nixcfg`'s typed projection adopts these fields (W4), the two raw
  fields (`RawDesktopSettings::{font_fallback_paths,true_color}`) are gated
  behind the `shell-ext` Cargo feature. `rio` enables it and the crate's own
  tests enable it through a self dev-dependency; the validated and resolved
  types always carry `ShellFont::fallback_paths` and `Shell::true_color`, and
  codec encode/decode emit and validate them in either configuration.

## Amendment 2026-12-21: declarative rio startup windows (owner-approved)

`version` stays `1`. Every existing fixture here remains byte-identical and
decodes; an empty `startupWindows` list emits no lines. Full contract:
`docs/netmgr-and-startup-layout-contract.md` Contract C.

* Exported additions: `GeometryValue { Px(i64), Text(String) }`,
  `StartupWindow { command, x, y, width, height, label: Option<String>, workspace: i64 }`,
  `LaunchMeta::startup_windows: Vec<StartupWindow>`, and
  `validate_startup_windows(&[StartupWindow]) -> Result<(), DesktopError>`.
  `DesktopSettings` and `RawDesktopSettings` are unchanged.
* Validation rows 25+ (code `E_DESKTOP_STARTUP_WINDOW`, paths relative to
  `services.desktop`): row 25 `startupWindows` length ≤ 32; row 26 for each
  index `i` in list order: `command` (1..=256 bytes, no byte < 0x20 or 0x7F),
  `x`, `y`, `width`, `height`, then `label` when non-null (1..=64 bytes, same
  control-byte rule), then `workspace` (0..=64).  Anything else in an entry
  is rejected by the typed option layer (`r9-nixcfg` / Nix submodule) before
  validation.
* Geometry grammar (whole string, canonical decimal, no leading zeros except
  `0`): `x` text `^(left|center|right)([+-](0|[1-9][0-9]*))?$` with captured
  offset absolute value ≤ 16384, or `^(0|100|[1-9][0-9]?)%$`; `y` text the
  same with `top|middle|bottom`; `width`/`height` text
  `^full([+-](0|[1-9][0-9]*))?$` with offset ≤ 16384, or
  `^(100|[1-9][0-9]?)%$`.  Integers: `x`/`y` in −16384..=16384,
  `width`/`height` in 1..=16384.
* Wire: one line per window in list order after all `autolaunch=` lines and
  before sorted scalar keys:
  `startupWindow=command=<field> x=<geom> y=<geom> width=<geom> height=<geom> label=<field> workspace=<int>`.
  `<field>` (`escape_field`/`unescape_field`) escapes `%`, every byte
  `<= 0x20` (including space), and `0x7F` as uppercase `%HH`; other UTF-8
  bytes stay literal.  Geometry is canonical base-10 integer for `Px`, else
  `escape_field(raw text)`; label is escaped or empty for `null`; workspace
  is canonical decimal.  Omitted entirely when empty.
* Decoder: legacy (headerless) rejects `startupWindow` as `UnknownKey`.  v1
  accepts repeated `startupWindow` lines; each must have exactly seven
  single-space-separated `key=value` fields in the canonical order, else
  `BadValue { key: "startupWindow" }` (including bad escapes and bad
  canonical integers).  Startup windows are re-validated after settings
  validation; failure is `CodecError::Invalid(DesktopError)`.  Encode
  re-validates settings then startup windows (`Invalid`); a legacy encode
  with non-empty startup windows is `LegacyCustomized`.


## Amendment 2026-12-23: rio appearance geometry and bevels (owner-approved)

`version` stays `1`. Every existing fixture remains byte-identical and decodes.
Full option contract, types and semantics: `docs/r9-desktop-customization.md`
§3 and §13.

* New options under `services.desktop.theme`:
  `window.cornerRadius` (0…256, default 0), `window.bevel.enable` (bool,
  default false), `menu.cornerRadius` (0…64, default 0),
  `menu.itemCornerRadius` (0…32, default 0), `menu.itemGap` (0…16, default
  0), `menu.itemInset` (0…16, default 0), `menu.itemBevel.enable` (bool,
  default false), `menu.itemBevel.thickness` (1…8, default 1),
  `scrollbar.trackCornerRadius` (0…32, default 0),
  `scrollbar.thumbCornerRadius` (0…32, default 0), and
  `colors.menuItemBg` (null or colour, default null).
* Raw fields: `RawDesktopSettings::{theme_window_corner_radius,
  theme_window_bevel_enable, theme_menu_corner_radius,
  theme_menu_item_corner_radius, theme_menu_item_gap, theme_menu_item_inset,
  theme_menu_item_bevel_enable, theme_menu_item_bevel_thickness,
  theme_scrollbar_track_corner_radius, theme_scrollbar_thumb_corner_radius}`;
  validated `Theme::{window_corner_radius, window_bevel, menu_corner_radius,
  menu_item_corner_radius, menu_item_gap, menu_item_inset, menu_item_bevel,
  menu_item_bevel_thickness, scrollbar_track_corner_radius,
  scrollbar_thumb_corner_radius}`; resolved `ResolvedDesktop` carries the same
  ten values. `menuItemBg` is the 30th `ColorRole`, inserted after `menuBg`.
* Validation adds rows 6a…6i in the table order above. `E_DESKTOP_RADIUS`,
  `E_DESKTOP_MENU_LAYOUT` and `E_DESKTOP_BEVEL` are new codes;
  `window.bevel.enable = true` with `borderWidth < 2` reports `E_DESKTOP_BORDER`
  at `theme.borderWidth`.
* Resolution: each preset table gives `menuItemBg` the same value as `menuBg`.
  A null `menuItemBg` inherits the *resolved* `menuBg` (so overriding `menuBg`
  propagates unless `menuItemBg` is also set).
* Wire: the ten new scalars are optional and omitted when equal to their
  classic default (`0`, `false`, or thickness `1`); `theme.colors.menuItemBg`
  is optional and omitted when null. An explicit default value decodes to the
  default and re-encodes as omission. A repeated key is `DuplicateKey`, a
  malformed value is `BadValue`, an unknown key is `UnknownKey`; headerless
  legacy files reject all new keys as `UnknownKey`.

## Amendment 2026-12-26: `services.desktop.ornaments` (owner-approved)

`version` stays `1`. Every existing fixture remains byte-identical and decodes.
Toggling `enable` is the master opt-in: when `false`, rio preserves classic
frames, while non-default dormant ornament settings remain representable.

* Options under `services.desktop.ornaments`:
  `enable` (bool, default `false`), `dwellDelayMs` (integer 0…3600000, default
  10000), `growthTickMs` (integer 10…2000, default 125), `defaultTheme`
  (`moss`, `pillars`, `serifs`, `filigree`, `by-label`; default `by-label`),
  `pillarLedges` (`windows`, `screen-bottom`; default `windows`),
  `pillarFade` (`bayer-dither`, `smooth-alpha`; default `bayer-dither`), and
  `vineSway` (bool, default `false`).
* Raw fields: `RawDesktopSettings::{ornaments_enable,
  ornaments_dwell_delay_ms, ornaments_growth_tick_ms,
  ornaments_default_theme, ornaments_pillar_ledges, ornaments_pillar_fade,
  ornaments_vine_sway}` (always present, not gated by `shell-ext`). Validated
  `DesktopSettings::ornaments` / `Ornaments`; resolved
  `ResolvedDesktop::ornaments` copies the validated value. Exported enums:
  `OrnamentTheme`, `PillarLedges`, `PillarFade`.
* Validation adds rows 24a…24c in the table above, after row 24 and before the
  startup-window rows. New codes: `E_DESKTOP_ORNAMENT_TIMING`,
  `E_DESKTOP_ORNAMENT_THEME`, `E_DESKTOP_ORNAMENT_PILLAR`. The booleans cannot
  fail. Range checks stay on the signed `i64` before conversion to `u32`.
* Wire: seven optional scalar keys, bytewise sorted as
  `ornaments.defaultTheme`, `ornaments.dwellDelayMs`, `ornaments.enable`,
  `ornaments.growthTickMs`, `ornaments.pillarFade`,
  `ornaments.pillarLedges`, `ornaments.vineSway`. Each is omitted at its
  default and present only when non-default; `enable=false` is omitted, and
  non-default dormant settings (for example `dwellDelayMs` while disabled)
  still encode. Strings use the normal escaping rule.
* Absent keys decode to defaults. An explicit default value decodes to the
  default and re-encodes as omission. A repeated key is `DuplicateKey`, a
  malformed value is `BadValue`, and an unknown key is `UnknownKey`. Headerless
  legacy files reject all seven keys as `UnknownKey`, and a legacy encode with
  non-default ornaments is `LegacyCustomized`. Pre-amendment readers may reject
  the new keys as `UnknownKey`; rio and r9-rebuild ship together.
