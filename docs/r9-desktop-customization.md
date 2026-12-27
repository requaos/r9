# Desktop customization: operator guide

How to configure the native arm64 `rio` desktop through `services.desktop`, apply changes and diagnose problems. It covers the behaviour implemented on `feat/declarative-desktop`. The design and its reasoning are in [`r9-declarative-desktop-plan.md`](r9-declarative-desktop-plan.md). The frozen wire and validation contract is [`sys/src/lib/r9-desktop-config/CONTRACT.md`](../sys/src/lib/r9-desktop-config/CONTRACT.md). If this guide disagrees with the contract, the contract is correct.

## 1. Overview and data flow

```
/cfg/r9/configuration.nix
  │  r9-rebuild (Rust evaluator)  ≡  host module nix/modules/r9-node-options.nix
  ▼  validate: first failure → [E_DESKTOP_*] services.desktop.<path>
/cfg/r9/generations/gen-NNNN/svc/desktop.cfg      (UTF-8 text, version=1, ≤ 64 KiB)
  │  switch / rollback rewrites /cfg/r9/current   (text file containing "gen-NNNN")
  ▼
rio (login session)  reads current every 1 s → decode → resolve → prepare assets off the event loop
  ▼  swaps the new snapshot in between gestures; shells, PIDs, focus and Z-order are kept
pixels (native compositor) · pointer remapper · wheel policy · shell font
```

* Both evaluators accept the same options and produce the same canonical JSON and the same first error code. The `gates/nixcfg` parity gate checks this.
* Settings are validated even while `enable = false`. Only an enabled desktop generates a `rio` unit and `desktop.cfg`.
* `rio` reads only the generated file. Asset paths such as a wallpaper or a `.font` file point to files on the guest. The generation stores the path, not the file's contents.

## 2. Complete example

Verified example: the Rust evaluator and the host module (`nix --offline eval`) both accept it on `x86_64` and `aarch64`, with identical normalized JSON. It extends the design §2 example.

```nix
{ ... }:
{
  networking = { sysname = "desk"; domain = "glenda.r9"; };
  mesh.authority = { enable = true; mode = "standalone"; };
  system.stateVersion = "2026.12";

  services.desktop = {
    enable = true;
    vdbar.localWorkspaces = 4;
    autoLaunch = [ "acme" ];
    background = { image = "/lib/wall/shore.png"; fit = "fill"; color = "#18252D"; };
    theme = {
      preset = "dark";
      borderWidth = 3;
      colors = { focusBorder = "#65D9BF"; cursor = "#FFCA68"; windowBgUnfocused = "#232830F0"; };
    };
    effects = {
      dropShadow = { enable = true; offsetX = -3; offsetY = 6; radius = 10; spread = 1;
                     color = "#051020CC"; opacity = 40; };
      windowOpacity = { focused = 100; unfocused = 85; };
    };
    shell.font = { source = "builtin"; family = "mono"; scale = 2; lineSpacing = 3; padding = 8; };
    input = {
      mouse = {
        bindings = [ "ctrl+right=button2" "alt+left=button3" "shift+right=cut"
                     "meta+left=paste" "left+right=middle" "ctrl+alt+middle=button1" ];
        chordWindowMs = 55;
        chordSlopPx = 4;
      };
      scroll = { linesPerStep = 5; invert = true; followsPointer = false; };
    };
  };
}
```

The generated `svc/desktop.cfg` (`r9_desktop_config::encode`, 1115 bytes, the same on both architectures) is shown below. It contains the launch header, every non-null scalar sorted by key, and then the bindings in list order. Null leaves are omitted.

```
version=1
vdbar=true
workspaces=4
autolaunch=acme
background.color=#18252D
background.fit=fill
background.image=/lib/wall/shore.png
effects.dropShadow.color=#051020CC
effects.dropShadow.enable=true
effects.dropShadow.offsetX=-3
effects.dropShadow.offsetY=6
effects.dropShadow.opacity=40
effects.dropShadow.radius=10
effects.dropShadow.spread=1
effects.windowOpacity.focused=100
effects.windowOpacity.unfocused=85
input.mouse.chordSlopPx=4
input.mouse.chordWindowMs=55
input.scroll.followsPointer=false
input.scroll.invert=true
input.scroll.linesPerStep=5
shell.font.antialias=false
shell.font.family=mono
shell.font.lineSpacing=3
shell.font.padding=8
shell.font.scale=2
shell.font.size=0
shell.font.source=builtin
shell.font.weight=normal
theme.borderWidth=3
theme.colors.cursor=#FFCA68
theme.colors.focusBorder=#65D9BF
theme.colors.windowBgUnfocused=#232830F0
theme.preset=dark
input.mouse.bindings=ctrl+right=button2
input.mouse.bindings=alt+left=button3
input.mouse.bindings=shift+right=cut
input.mouse.bindings=meta+left=paste
input.mouse.bindings=left+right=middle
input.mouse.bindings=ctrl+alt+middle=button1
```

Never edit this file by hand. Strings escape `%`, control bytes and DEL as `%HH`. The decoder rejects unknown keys, duplicate keys, a missing scalar, CR, invalid UTF-8 and files over 65536 bytes.

## 3. Option reference

Paths are relative to `services.desktop`. Integer ranges are inclusive. A path with an error code is checked by an ordered assertion. A wrong Nix type or an unknown key is a native evaluator error with no code (§10).

| Path | Type | Default | Accepted values | Code |
|---|---|---|---|---|
| `enable` | bool | `false` | | — |
| `windowManager` | enum | `"rio-gpui"` | `rio-gpui` | — |
| `vdbar.enable` | bool | `true` | | — |
| `vdbar.localWorkspaces` | positive int | `4` | ≥ 1 | — |
| `autoLaunch` | [str] | `[ "acme" ]` | program names | — |
| `exportRemoteRio`, `plumber.enableR9Enroll` | bool | `false`, `true` | | — |
| `background.image` | ?str | `null` | guest path (below) | `PATH` |
| `background.fit` | str | `"cover"` | `cover` `fill` `contain` `fit` `stretch` `center` `tile` | `FIT` |
| `background.color` | ?str | `null` | colour; replaces the `desktop` role | `COLOR` |
| `theme.preset` | str | `"plan9-classic"` | `plan9-classic` `dark` `light` | `PRESET` |
| `theme.colors.<role>` | ?str | `null` (30 roles, §4) | colour | `COLOR` |
| `theme.borderWidth` | int | `4` | 0…16 px | `BORDER` |
| `theme.window.cornerRadius` | int | `0` | 0…256 px | `RADIUS` |
| `theme.window.bevel.enable` | bool | `false` | requires `borderWidth` ≥ 2 | `BORDER` |
| `theme.menu.cornerRadius` | int | `0` | 0…64 px | `RADIUS` |
| `theme.menu.itemCornerRadius` | int | `0` | 0…32 px | `RADIUS` |
| `theme.menu.itemGap` | int | `0` | 0…16 px | `MENU_LAYOUT` |
| `theme.menu.itemInset` | int | `0` | 0…16 px | `MENU_LAYOUT` |
| `theme.menu.itemBevel.enable` | bool | `false` | | — |
| `theme.menu.itemBevel.thickness` | int | `1` | 1…8 px | `BEVEL` |
| `theme.scrollbar.trackCornerRadius` | int | `0` | 0…32 px | `RADIUS` |
| `theme.scrollbar.thumbCornerRadius` | int | `0` | 0…32 px | `RADIUS` |
| `effects.dropShadow.enable` | bool | `false` | | — |
| `effects.dropShadow.offsetX` / `offsetY` | int | `4` / `6` | −128…128 px | `SHADOW` |
| `effects.dropShadow.radius` / `spread` | int | `8` / `0` | 0…64 / 0…32 px | `SHADOW` |
| `effects.dropShadow.color` | str | `"#000000"` | colour | `COLOR` |
| `effects.dropShadow.opacity` | int | `35` | 0…100 % | `OPACITY` |
| `effects.windowOpacity.focused` / `unfocused` | int | `100` / `100` | 0…100 % | `OPACITY` |
| `shell.font.source` | str | `"builtin"` | `builtin` `plan9` | `FONT_SOURCE` |
| `shell.font.family` | str | `"mono"` | `mono` only | `FONT_SOURCE` |
| `shell.font.path` | ?str | `null` | null for `builtin`; a guest path ending `.font` for `plan9` | `PATH`, `FONT_SOURCE` |
| `shell.font.scale` | int | `2` | 1…6 | `FONT_METRICS` |
| `shell.font.size` | int | `0` | 0 (scaled native height) or 6…96 px | `FONT_METRICS` |
| `shell.font.lineSpacing` / `padding` | int | `2` / `6` | 0…32 px | `FONT_METRICS` |
| `shell.font.weight` | str | `"normal"` | `normal` `bold` | `FONT_WEIGHT` |
| `shell.font.antialias` | bool | `false` | | — |
| `input.mouse.bindings` | [str] | `[ ]` (identity) | grammar §5, unique triggers, ≤ 112 | `BINDING`, `BINDING_CONFLICT` |
| `input.mouse.chordWindowMs` | int | `55` | 0…250 ms | `CHORD_TIMING` |
| `input.mouse.chordSlopPx` | int | `4` | 0…32 px | `CHORD_TIMING` |
| `input.scroll.linesPerStep` | int or str | `1` | any positive integer, or `"page"` | `SCROLL` |
| `input.scroll.invert` / `followsPointer` | bool | `false` / `true` | | — |
| `input.scroll.wheel.enable` | bool | `true` | `false` drops all wheel input | — |

Codes are shown without the `E_DESKTOP_` prefix.

* **Colour:** `#` followed by exactly 6 or 8 hex digits in either case, with alpha last (`#RRGGBBAA`). `#RRGGBB` is opaque. The original spelling is kept.
* **Guest path:** quoted absolute string of 2…1024 bytes. It must not contain control bytes, `//`, a trailing `/`, or a `.` or `..` component. A Nix path literal (`./x.png`) is a type error. Nothing is read when the configuration is evaluated.

## 4. Palette roles and presets

Precedence: preset → each non-null `theme.colors.<role>` → `background.color` (`desktop` role only). A translucent `desktop` is flattened over the preset's opaque desktop colour. `=` marks an inheriting role: a null `windowBgUnfocused` follows the *resolved* `windowBg`, a null `cursor` follows the resolved `windowFg`, and a null `menuItemBg` follows the resolved `menuBg`. Overriding the parent therefore carries through to the child unless the child is also set. Other roles keep their alpha. `cursor` is the insertion caret. The mouse pointer uses `pointerFill`/`pointerOutline`.

| Roles | `plan9-classic` | `dark` | `light` |
|---|---|---|---|
| `desktop` | 777777 | 181B20 | DDE4EA |
| `windowBg`, `windowBgUnfocused`, `windowFg`, `cursor` | FFFFFF = 000000 = | 22262D = E8EDF2 = | FFFFFF = 18222B = |
| `focusBorder`, `idleBorder` | 55AAAA 9EEEEE | 65C5BB 495563 | 287E89 A8C6CD |
| `scrollBg`, `scrollThumb`, `scrollRule` | CCCCCC 777777 888888 | 333B45 8297AB 566578 | DCE4E9 718795 9EAFBA |
| `menuBg`, `menuItemBg`, `menuBorder`, `menuHover`, `menuText`, `menuHoverText` | EAFFEA EAFFEA 448844 448844 000000 FFFFFF | 273139 273139 65C5BB 28665F E8EDF2 FFFFFF | F4FAF7 F4FAF7 357666 357666 18222B FFFFFF |
| `sweep`, `selectionBg`, `selectionFg` | DC3030 9EEEEE 000000 | FF796C 365E75 FFFFFF | BD3232 BAE4EC 18222B |
| `pointerFill`, `pointerOutline` | FFFFFF 000000 | FFFFFF 101317 | FFFFFF 18222B |
| `titleBg`, `titleFocused`, `titleIdle`, `gpuPlaceholder` | D6D6D6 0F766E 64748B 2A2A2A | 303943 65C5BB 9AACBD 181B20 | E6EEF2 287E89 586F7D DDE4EA |
| `vdbarBg`, `vdbarActive`, `vdbarTab`, `vdbarText`, `vdbarBadge` | 1F2938 2E7D32 3B4A5F FFFFFF 0B1220 | 11161B 28665F 394655 E8EDF2 070B10 | D2E0E7 92D5CC BACAD5 18222B 357666 |

Values come from `resolve.rs` and match design §2. `plan9-classic` reproduces the classic native pixels. Shell colours never recolour an application's own pixels.

## 5. Mouse bindings

Each entry is `trigger=target`. Entries are lowercase, contain no whitespace and are translated before window routing. Applications receive the result as logical buttons; a binding never runs a command.

| Part | Grammar |
|---|---|
| trigger | optional modifiers `ctrl`, `alt`, `shift`, `meta`, then one or more of `left`, `middle`, `right`, joined by `+` **in that order**. That gives 16 × 7 = 112 triggers. `meta` includes Super/Command. |
| target | one or more of `button1`, `button2`, `button3` joined by `+` in that order, **or** a single alias |
| aliases | `middle` / `exec` = button2 · `plumb` = button3 · `cut` / `snarf` = button1+button2 · `paste` = button1+button3 |
| rejected | missing `=`, empty side, unknown or uppercase token, repeated token, wrong order, wheel tokens (`wheel*`, `scroll*`, `button4`, `button5`), alias mixed with tokens (`E_DESKTOP_BINDING`); a trigger already used by an earlier entry after list merging (`E_DESKTOP_BINDING_CONFLICT`) |

| Binding | Effect |
|---|---|
| `ctrl+right=button2` | Ctrl + right button acts as middle (button 2) |
| `left+right=middle` | left and right pressed together within `chordWindowMs` and `chordSlopPx` act as middle |
| `shift+right=cut` | one gesture produces the button1+button2 chord (`rc`: snarf and delete the editable selection) |
| `meta+left=paste` | button1+button3 chord (`rc`: insert snarf) |
| `ctrl+alt+middle=button1` | modifiers can remap any physical button |

Matching rules, from `pointer.rs`:

* An entry with exactly the held modifiers wins. Otherwise the unmodified entry applies, otherwise the identity mapping. Modifiers are captured at the first press, and a modifier change alone never toggles a button.
* `rio` waits only when a press could start a multi-button trigger. Without multi-button entries, no latency is added. `chordWindowMs = 0` accepts only presses that arrive in the same sample.
* Pressing left, holding it, then pressing right after the window gives ordinary paste (masks 1, 5, 1, 0). Holding left and then pressing Ctrl+right with `ctrl+right=button2` gives 1, 3, 1, 0.

**Two-button trackpad recipe** (both evaluators accept it):

```nix
services.desktop.input.mouse = {
  bindings = [ "left+right=middle" "ctrl+right=button2" "shift+right=cut"
               "meta+left=paste" "alt+right=plumb" ];
  chordWindowMs = 70;   # widen slightly if simultaneous presses are missed
};
```

Modifier entries need the B1 kernel (§9). On an older kernel `left+right=middle` still works, and `rio` logs a warning once.

In a plain `rc` window: B1 selects text, B1+B2 cuts the editable selection (history is copy-only), B1+B3 pastes, B2 opens the edit menu (`cut`, `paste`, `snarf`, `send`) and B3 opens the window menu. A window whose client has opened `/dev/mouse` receives every logical button.

## 6. Scrolling

| Option | Behaviour |
|---|---|
| `linesPerStep = N` | A shell window moves N wrapped rows per wheel detent. Wheel up moves toward older text. |
| `linesPerStep = "page"` | Moves `max(1, visible rows − 1)` rows per detent. |
| `invert` | Reverses the direction once, for shells and GUI clients alike. |
| `followsPointer = true` | The wheel goes to the hovered window, or to the focused window if none is hovered. With `false` it always goes to the focused window. A window that holds a pointer gesture keeps the wheel until release. Open menus consume the wheel. Scrolling never raises or focuses a window. |
| `wheel.enable = false` | `rio` discards every wheel detent, from the extended and the legacy mouse device alike, before any of the rules above: no shell window scrolls and no GUI client sees a pulse. Buttons are unaffected. It applies on switch or rollback without restarting the session. In `desktop.cfg` the key appears only when `false` (`input.scroll.wheel.enable=false`). |

GUI clients receive exactly one pulse (mask 8 or 16) per detent, followed by their held mask. They read the step from the per-window file `/dev/scroll` (`N\n` or `page\n`). The `r9-draw` helper and the GPUI adapter apply it. Outside `rio`, standalone GPUI keeps its three-line default. The wheel needs B1 (§9).

## 7. Shell font

The font applies to shell windows that `rio` draws. Menu text is not affected.

| Setting | Effect |
|---|---|
| `source = "builtin"` | 6×8 design cell (5×7 ink). Defaults give a **12×16** glyph, an **18 px** row pitch (height + `lineSpacing`) and **6 px** padding. |
| `source = "plan9"`, `path = "/…/x.font"` | Bounded Plan 9 `.font` reader. Subfonts must be uncompressed `k1`/`k2`/`k4`/`k8` and fixed pitch. Limits: 256 ranges, 16 MiB of assets, 4096 cached glyphs, 8 MiB mask cache. |
| `scale` | Integer multiple of the native cell. Ignored when `size > 0`. |
| `size` | Glyph height in px. Width is the proportional advance, rounded. |
| `lineSpacing`, `padding` | Extra px between rows, and the inset from the window edge. |
| `antialias` | Coverage-filtered scaling. The default is nearest-neighbour. |
| `weight = "bold"` | Dilates each glyph by one pixel within its cell. |

A rune missing from the face is drawn as the builtin replacement in the same cell. An unusable face falls back to the builtin font at the requested metrics and logs `rio: shell font <path>: <reason>; using builtin font` once. A style change reflows the text and clamps scrollback. The transcript and the line being edited are kept. There is no TTF rasterizer.

## 8. Wallpaper

| Item | Behaviour |
|---|---|
| Formats | PNG, JPEG, BMP, GIF (first frame), PPM/PGM/PBM (`P1`…`P6`), TGA (detected only from a `.tga` name) |
| Limits | 16 MiB file, 8192 px per axis, 16 Mi pixels. All are checked before allocating memory or decompressing. |
| Fit | `cover`/`fill`: scale to cover and crop centred. `contain`/`fit`: scale to fit with centred bars. `stretch`: scale each axis independently. `center`: no scaling, clipped. `tile`: repeat from the top left. |
| Bars and transparency | The resolved `desktop` colour, set by `background.color` or `theme.colors.desktop`. Translucent source pixels are blended over it once. |
| Failure | A missing, corrupt, unsupported or oversized image falls back to the solid colour and logs `rio: wallpaper <path>: <why>; using solid colour` once. |
| Caching | Read and decoded once for each configuration load, off the event loop. A resize rescales from the source. The menu `Reload` retries the image. |

The generation pins only the path. Point wallpapers at immutable files so that rollback reproduces the same pixels. For a solid desktop, leave `image` null and set `background.color`.

## 9. Effects and kernel capabilities

| Effect | Native compositor (login `rio`) | GPUI compositor path |
|---|---|---|
| Drop shadow | Box-blurred coverage mask, offset and spread. The window footprint is knocked out, and masks are cached in an LRU capped at 16 MiB. Off when `enable = false` or when the final alpha `(color.a × opacity + 50) / 100` is 0. | Dropped. The r9-gpui presenters (`software.rs` and the trait default) report `PresenterCapabilities::NONE`, so the frame records `ShadowUnsupported`. |
| Shell body opacity | The body (background, scroll bar, selection, text, caret) is scaled once and blended over the scene below. At 0 the body is not drawn, but its border and hit area remain. At 100 the opaque fast path is used. | Opaque, with an `OpacityUnsupported` diagnostic. |
| GUI window opacity and Z-order | B2 kernel only. Named images are replayed in stacking order and blended at the body percentage. | External `#G` surfaces are always opaque, and the host blit never blends. |

| Kernel feature | Provides | On an older kernel |
|---|---|---|
| **B1** `/dev/draw/mousex` (54-byte records with a modifier byte and sequence number). `virtdesktop` (arm64) and `q35desktop` (x86_64) virtio-input. | Modifier-aware bindings | `rio` falls back to `/dev/mouse`. Modifier entries are ignored, and `rio: modifier mouse bindings ignored: pointer source reports no modifiers` is logged once. Bindings without modifiers still work. |
| **B1** `REL_WHEEL` decoding (wheel pulses 8/16 on both mouse streams) | The wheel | No wheel events. |
| **B2** `composite on` plus `/dev/draw/<cid>/damage` | Correct stacking of GUI windows under shells, menus and shadows; GUI opacity; redraw on GUI damage | One `rio: degraded GUI effects (<why>): named windows keep legacy presentation` line. GUI windows are drawn opaque and can paint over windows and menus above them. Shell effects still work. |

## 10. Applying changes

| Command (guest) | Effect on the desktop |
|---|---|
| `r9-rebuild check --config <cfg>` | Evaluates and validates only. |
| `r9-rebuild build --config <cfg>` | Stages `gen-NNNN`, including `svc/desktop.cfg`. `current` is unchanged, so nothing changes on screen. |
| `r9-rebuild switch --config <cfg>` | Stages the generation, rewrites `current` and prints `desktop: session reload pending (gen-NNNN)`. The logged-in `rio` picks it up within about 1 s. |
| `r9-rebuild switch … --apply` | As `switch`, and also reconciles the other services. `rio` is never stopped, started or restarted. The `APPLIED … session_pending=N` line counts desktop changes left to the session. |
| `r9-rebuild rollback [--to gen-NNNN]` | Rewrites `current`. The session follows the earlier generation in the same way. |

| Change | When it takes effect |
|---|---|
| Theme, colours, border, effects, wallpaper, font, bindings, chord timing, scroll | Live, without restarting `rio` or the shells. Windows, shell PIDs, focus, Z-order and snarf are kept. The swap waits until all buttons are released and no menu or sweep is open. |
| `enable` turned on or off | Next login: `desktop: enable takes effect at next login` and `desktop: disable takes effect at next login`. After a disable, a session that is still running returns to classic. |
| `autoLaunch`, `vdbar.*` (launch metadata) | Next login. A reload never relaunches programs. `r9-rebuild` prints `desktop: launch-list change takes effect at next login` only for `autoLaunch` changes. A `vdbar.*` change prints only the reload-pending line. |

Config source selection: `rio -c PATH` > `R9_RIO_CONFIG` > `/cfg/r9/current` > built-in classic.

* The login session runs plain `rio`, so it follows `current`. A `-c` that names the current generation's file also follows. Any other `-c` path, or `R9_RIO_CONFIG`, pins that file, which is reloaded only from the menu.
* `current` must contain exactly `gen-` and 4…10 digits, zero-padded to the canonical width.
* **`Reload`** in the B3 `rio` menu rereads the selected source and retries assets.
* `rio --stdio` (wsys) loads the same selection once at startup.

## 11. Troubleshooting

| Symptom / message | Meaning and fix |
|---|---|
| `[E_DESKTOP_<X>] … services.desktop.<path>: <detail>` from `r9-rebuild` | Only the first failure is reported, in the `CONTRACT.md` order. Example: `[E_DESKTOP_BINDING] … input.mouse.bindings[4]: "right+left=middle": tokens out of canonical order`. Fix that one and run again. |
| Type error or unknown option (no code) | Wrong Nix type or misspelled key. Both evaluators reject unknown keys anywhere under `services.desktop`, including inside a `mkIf false` body. |
| `desktop config <source>: <error>; keeping last good configuration` | A reload failed (decode error, unreadable file, bad `current`, or a generation that declares `rio` but has no `desktop.cfg`). The previous snapshot stays active. The message is printed once per source and revision. Fix the file, then switch again or use `Reload`. |
| `…; using classic` | Same failure at startup. `rio` starts with the built-in classic desktop. A missing default source is silent. |
| `rio: wallpaper …; using solid colour` / `rio: shell font …; using builtin font` | Asset fallback (§7, §8). The rest of the configuration still applies. |
| `rio: degraded GUI effects (…)` / `rio: modifier mouse bindings ignored…` | The kernel lacks B2 / B1 (§9). |
| Change not visible after `switch` | Wait at least 1 s and release all buttons; the swap is deferred during a gesture or while a menu is open. Check whether `rio` was started with a pinned `-c`/`R9_RIO_CONFIG`. For launch or enable changes, log in again. |
| Performance check | `R9_RIO_STATS=1` makes `rio` log `rio: stats PerfCounters { frames, wallpaper_decodes, wallpaper_rescales, shadow_builds, scratch_allocs, blends, full_uploads, partial_uploads, upload_pixels, gui_draws, cursor_moves, damage_polls }` deltas whenever frames or cursor moves change. An unchanged redraw should show no decodes, rescales or shadow builds. |
| Live evidence | `bash nix/gates/desktop-root-evidence.sh` inside `nix develop` composes each boot through `r9-vm --print` from `gates/nix/desktop-a64.nix` at 1024×768 and 1920×1080, drives `r9ev` and QMP input over the persistent Fossil root, and writes `target/gates/t8-6/root-evidence/<utc>-<rev>/`. On x86_64 Linux/KVM, `nix run .#boot-r9-desktop` (`gates/nix/desktop-x64.nix`) drives the GTK GL window under Xvfb. `R9_EVIDENCE_DISPLAY=none` is refused. |

## 12. Known limitations

* **Evaluator subset.** The Rust evaluator supports `lib.mkDefault`, `mkForce`, `mkOverride`, `mkIf`, `mkMerge`, `optional` and `optionals`. It does **not** support `mkBefore`, `mkAfter` or `mkOrder`, floats or impure builtins. List definitions concatenate with imports first, then in definition order.
* **acme page scroll.** The `acme` binary serves stdio and has no GPUI main loop, so its GPUI wheel and page-scroll path is exercised only in adapter tests, not in production.
* **Transparent GUI pixels.** `windowOpacity` is the supported way to make a window translucent. Alpha below 255 inside a GUI client's own image is not a supported effect, and the compositor tests cover only opaque client images.
* **Old kernels.** Without B2, GUI clients ignore Z-order and opacity. Without B1 there is no wheel and no modifier bindings. Both desktop kernel profiles (`virtdesktop` on aarch64 and `q35desktop` on x86_64 since T5) wire virtio-input (`keyboard`, `tablet`, `/dev/draw/mousex`, and wheel pulses); non-desktop shell profiles omit virtio-input.
* **Ordering limit (B1).** Modifiers are sampled when the device is polled. If a whole Ctrl press, click and release is already queued before the tablet is sampled, the original order cannot be recovered. The tick-driven pump makes this unlikely, not impossible.
* **GPUI effects.** No r9-gpui presenter supports shadows, alpha or wallpaper textures yet, so these effects appear only through the native compositor. GPU-bound `#G` surfaces are always opaque and are outside B2's Z-order management.
* **Fonts.** Native Plan 9 bitmap faces (`source = "plan9"`) and Phase 20 TTF/OTF faces (`source = "ttf"` via `fontdue`, with store-delivered `r9-fonts` and `r9-nerd-fonts`) are supported. `family` must be `mono`.
* **Pointer parsing.** `r9-rebuild` reads `current` more loosely than `rio`. A hand-edited pointer that `r9-rebuild` accepts can still be rejected by `rio`, which then keeps the last good configuration.
* **B2 details.** Unpublishing cuts child links only when no other alias publishes the same image. The existing shared `pending_flush` race and the `refresh` offset bug in devdraw are not fixed by B2.
* **Rounding.** `guitools` `Rgba::over` truncates rather than rounds, so blended pixels can differ by one unit from an exact rounded result.
* **Milestone gates.** The tracker has not yet recorded live evidence or performance-gate results (§7 of the design). Treat live behaviour on hardware as unverified until it does.


## 13. Appearance geometry, bevels and compatibility

The default configuration is classic Plan 9: every corner radius is `0`, both
bevels are off, menu items have no gap or inset, and every renderer produces the
same pixels as before.  The new options are additive; existing border and
colour names are unchanged.

* **Radius clamping.** Every requested radius is clamped to
  `min(radius, floor(width / 2), floor(height / 2))` at layout time.  Window
  `innerRadius = max(effectiveOuterRadius - borderWidth, 0)` and the body/client
  presentation is clipped to that inner rounded shape.  A borderless window
  with a nonzero radius still clips its body.  The client publication rectangle
  is still the existing inner rectangle.
* **Window bevel.** `theme.window.bevel.enable = true` derives a one-pixel
  highlight 35 % toward white (rounded half up) and a one-pixel shadow 35 %
  toward black from the focused or idle border colour, preserving alpha.  The
  highlight follows the top/left outer edge and arcs; the shadow follows the
  bottom/right edge and arcs; the remaining border thickness keeps the base
  colour.  It requires `borderWidth >= 2` (`E_DESKTOP_BORDER` at
  `theme.borderWidth`).
* **Menus.** `menu.cornerRadius` rounds the outer menu; `menu.itemCornerRadius`
  rounds each item independently.  `menu.itemGap` adds vertical space between
  item paint/hit rectangles (never clickable row area), and `menu.itemInset`
  insets item rectangles from the menu's inner sides.  A pill is
  `itemCornerRadius >= floor(itemHeight / 2)` (11 px for the current 22 px
  row).  `colors.menuItemBg` is the normal item face; it inherits the resolved
  `menuBg` when null.  Hovered items use `menuHover`.  With
  `menu.itemBevel.enable`, each item derives its highlight/shadow from its
  current normal or hover face and uses `menu.itemBevel.thickness` pixels per
  edge.
* **Scrollbars.** `scrollbar.trackCornerRadius` rounds the track and
  `scrollbar.thumbCornerRadius` rounds the thumb; the one-pixel rule stays
  square and thumb geometry, scrolling, wheel routing and hit regions are
  unchanged.
* **Shadows, occlusion and damage.** Rounded window/menu drop shadows follow
  the rounded outer shape; rounded windows do not grab, focus or raise from
  their transparent outer corners, and rounded occlusion/damage covers only the
  painted shapes.  Style changes repaint old and new extents live without
  restarting `rio` or losing windows, focus, shells or Z-order.
* **Wire compatibility.** The ten new scalars are optional `desktop.cfg` keys
  and are omitted when equal to their classic default (`0`, `false`, or item
  bevel thickness `1`); `theme.colors.menuItemBg` is omitted when null.
  Classic `desktop.cfg` files remain byte-identical and older readers can
  consume a newly generated classic configuration.
* **Examples.** [`docs/examples/desktop-modern.nix`](examples/desktop-modern.nix)
  (sleek dark, thin flat borders, rounded windows/menu, square items, rounded
  scrollbar, soft shadow) and
  [`docs/examples/desktop-modern-3d.nix`](examples/desktop-modern-3d.nix)
  (beveled window borders, rounded menu, separated pill items with a 2 px
  bevel).  They are complete configurations, not new palette presets.

## 14. Living window ornaments

Opt-in procedural decorations grow outside stationary native `rio` windows. The feature is disabled by default (`services.desktop.ornaments.enable = false`); a disabled desktop remains pixel-compatible with classic `rio`, and old configuration fixtures and `desktop.cfg` files remain byte-identical. The frozen v1 wire contract with the owner-approved additive amendment is in [`sys/src/lib/r9-desktop-config/CONTRACT.md`](../sys/src/lib/r9-desktop-config/CONTRACT.md).

```nix
services.desktop.ornaments = {
  enable = true;
  dwellDelayMs = 10000;          # 0..3600000 ms stillness before growth
  growthTickMs = 125;            # 10..2000 ms sampling cadence, not growth speed
  defaultTheme = "by-label";     # moss | pillars | serifs | filigree | by-label
  pillarLedges = "windows";      # windows | screen-bottom
  pillarFade = "bayer-dither";   # bayer-dither | smooth-alpha
  vineSway = false;              # periodic sway only for eligible moss vines
};
```

| Option | Default / validation | Meaning |
|---|---|---|
| `ornaments.enable` | `false` | Master opt-in; false clears all generators, caches and deadlines and renders classic frames. |
| `ornaments.dwellDelayMs` | `10000`, integer `0…3600000` (`E_DESKTOP_ORNAMENT_TIMING`) | Stillness before a visible settled window creates its generator. |
| `ornaments.growthTickMs` | `125`, integer `10…2000` (`E_DESKTOP_ORNAMENT_TIMING`) | Retained-state sampling and frame-coalescing cadence only; themes use elapsed `u64` time with bounded catch-up (`2000 ms` / `16` procedural quanta per callback), so changing the cadence does not change intrinsic growth speed or vsync. |
| `ornaments.defaultTheme` | `"by-label"`, enum `moss`, `pillars`, `serifs`, `filigree`, `by-label` (`E_DESKTOP_ORNAMENT_THEME`) | Fixed theme or label mapping. `by-label` is case-sensitive substring precedence: `acme`/`sam` → serifs; `stats`/`winwatch`/`faces` → pillars; `page`/`proof` → filigree; everything else → moss. |
| `ornaments.pillarLedges` | `"windows"`, enum `windows`, `screen-bottom` (`E_DESKTOP_ORNAMENT_PILLAR`) | Pillars land on visible stationary lower-window ledges or the screen bottom. |
| `ornaments.pillarFade` | `"bayer-dither"`, enum `bayer-dither`, `smooth-alpha` (`E_DESKTOP_ORNAMENT_PILLAR`) | Pillar materialization style. |
| `ornaments.vineSway` | `false` | Quantized ±1 px vine sway only when eligible visible moss vines exist; with `false`, static maturity contributes no ornament-owned timer deadline or ornament-only frame. |

Validation rows 24a–24c run after `input.scroll.linesPerStep` and before startup-window validation, with the same first-failure code/path parity in Nix, `r9-nixcfg` and `r9-desktop-config`.

**Wire keys.** Seven optional `version=1` keys are emitted only when non-default, in bytewise order: `ornaments.defaultTheme`, `ornaments.dwellDelayMs`, `ornaments.enable`, `ornaments.growthTickMs`, `ornaments.pillarFade`, `ornaments.pillarLedges`, `ornaments.vineSway`. Absent or explicit-default values decode to defaults and re-encode as omissions; duplicates and malformed values fail closed; headerless legacy files reject ornament customization (`LegacyCustomized` on encode, `UnknownKey` on decode of new keys).

**Runtime behaviour.**

* Only visible settled windows are eligible. Dwell expiry creates a deterministic elapsed-time generator; move, resize, sweep/drag interaction, label-driven theme change, hide, close, or workspace departure sheds the affected art immediately in the next scheduled complete frame (hide/close/off-workspace also remove pillar influence). Focus, terminal content, cursor changes and restacking alone do not reseed generators or change per-window quads/revision/deadlines unless a pillar ledge actually changes.
* Every emitted ornament quad is an integer screen-clipped rectangle strictly outside its owning window's canonical outer rectangle (including tapered-stroke extents), in front of the optional shadow and behind border/body/GUI/terminal within normal back-to-front slices. Ornaments add no hitboxes, do not change client coordinates/`/dev/wsys` geometry or hit tests, and are occluded naturally by higher windows and overlays.
* CPU (`FullScenePresenter`/`SceneRenderer`) and V3D/Mali (`V3dDesktop` complete `Scene`) consume the same ordered `OrnamentQuad` representation; no path primitive or backend shader is added. CPU ornament composition and the r9-gpui host oracle use canonical `+127` rounded straight-alpha source-over. Ornament visual revision participates in `SceneSnapshot` and prevents stale V3D/Mali pointer-only base-scene reuse; every scheduled frame is complete and present/flipped once, idle frames do nothing.
* Live activation (neutral pointer, no modal gesture) configures the retained manager from `DesktopStyle.resolved`: disable clears; theme change starts a new dwell; pillar ledge/fade changes rebuild pillar generators at the activation timestamp (never a zero timestamp); dwell/cadence changes preserve progress while resetting the next sample time; sway changes preserve structure and refresh quads/deadlines only on visible pixel change. Screen resize, seat generation changes and backend fallback/recovery force a complete repaint and reconcile screen clips/pillar targets.
* Resource limits are hard constants, not Nix options: at most 32 ornamented windows, 2 MiB generator memory per window, 8 MiB total ornament memory, 2 MiB aggregate occupancy-grid bytes (1 MiB per window, 262144 cells), bounded points/quads/tendrils/mushrooms/vines/columns/plates and a fixed 32-entry coalesced diagnostic table. Admission is one deterministic back-to-front pass; resource-shed windows retain no generator or deadline and are reconsidered only on membership/resource changes. Overflow sheds only the affected ornament without panic, unbounded allocation, partial output, or timer retry.

**Limitations and evidence.** Host tests (H) cover configuration, lifecycle, scheduler, full-frame CPU oracle equality and V3D/Mali mock scene/oracle parity; QEMU gate coverage is recorded in [`docs/rio-living-window-ornaments/VERIFICATION.md`](rio-living-window-ornaments/VERIFICATION.md). Physical Orange Pi VOP2/Mali and V3D hardware evidence remains pending/scope-pending as recorded there; no universal FPS or zero-total-process-wakeup claim is made. Static mature ornaments with `vineSway=false` contribute no ornament-owned wakeups, while configuration, managed-seat, GUI, input and recovery timers continue independently. Mali remains fail-closed unless its real production display backend exists; V3D physical validation requires a V3D-capable venue (Orange Pi RK3588S has no VideoCore/V3D path) and Raspberry Pi hardware is out of project scope without an explicit owner decision.
