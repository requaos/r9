# r9-desktop-config — frozen v1 contract

Source of truth for every consumer (r9-nixcfg, r9-rebuild, rio, host Nix parity).
Design: `docs/r9-declarative-desktop-plan.md` §2, §3.2, §5. Do not add a competing
`DesktopConfig`, `Color`, `FontConfig`, `MouseBinding` or codec anywhere else.

## Layers

| Layer | Type | Who builds it | Who reads it |
|---|---|---|---|
| Raw option values | `RawDesktopSettings` (+ `Default` = design defaults) | r9-nixcfg typed projection | `validate` |
| Validated, raw spellings kept | `DesktopSettings` | `validate` / `codec::decode` | canonical JSON, emitter, `codec::encode` |
| Runtime-resolved | `ResolvedDesktop` | `resolve` | rio only |
| Whole file | `DesktopFile { launch: LaunchMeta, settings }` | r9-rebuild / rio | — |

Raw spellings (`"fill"`, `"#18252d"`, binding strings, `"page"`) survive through
`DesktopSettings` so canonical JSON and `desktop.cfg` keep them; aliases, colour
bytes and binding masks are produced only by `resolve`.

## Validation order (first failure wins, identical to Nix assertion order)

Table order of design §2: background.image, background.fit, background.color,
theme.preset, theme.colors.<role> in `ColorRole::ALL` order, theme.borderWidth,
effects.dropShadow.{offsetX,offsetY,radius,spread}, effects.dropShadow.color,
effects.dropShadow.opacity, effects.windowOpacity.{focused,unfocused},
shell.font.source, shell.font.path (incl. builtin⇒null / plan9⇒`.font`),
shell.font.{scale,size,lineSpacing,padding}, shell.font.weight,
input.mouse.bindings (per index: syntax; then duplicates/conflicts; then count ≤112),
input.mouse.{chordWindowMs,chordSlopPx}, input.scroll.linesPerStep.
`DesktopError::code()` returns the bare `E_DESKTOP_*` string; `path()` the dotted
option path relative to `services.desktop` with `[i]` for list indices.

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
UTF-8, LF only, split on first `=`, strings percent-escape `%`, CR, LF and all
bytes < 0x20 and 0x7F as uppercase `%HH`. 64 KiB limit on encode and decode.
Headerless legacy file: only `vdbar`, `workspaces`, `autolaunch`; customization
= defaults (classic). Unknown key/version, duplicate scalar, missing scalar,
bad escape, invalid UTF-8, CR → `CodecError`.
