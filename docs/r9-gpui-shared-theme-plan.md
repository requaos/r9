# Shared r9-gpui theme, live appearance preview, and consistent app theming

- **Status:** implementation plan; not started
- **Written:** 2026-12-24
- **Baseline:** `main` at `9baf6670` (2026-12-23)
- **Scope:** `r9-gpui` and every app that consumes it: `inst`, `acme`, `chat-rs`, `rio`
- **Public option root:** `services.desktop` (`DesktopSettings` / `ResolvedDesktop`)
- **Related docs:** [`docs/rio-appearance-config/PLAN.md`](rio-appearance-config/PLAN.md), [`docs/r9-declarative-desktop-plan.md`](r9-declarative-desktop-plan.md), [`sys/src/lib/r9-desktop-config/CONTRACT.md`](../sys/src/lib/r9-desktop-config/CONTRACT.md)

## 1. Goal

Make the desktop appearance configuration a first-class, shared `r9-gpui`
concern instead of an app-by-app palette:

1. One `Theme` type in `r9-gpui`, derived from `DesktopSettings` /
   `ResolvedDesktop`, carrying all palette roles, geometry, effects and font
   selection.
2. One live theme source/watcher in `r9-gpui` so any app can follow
   `/cfg/r9/current`, `R9_RIO_CONFIG`, or an explicit preview config.
3. Every r9-gpui app (`inst`, `acme`, `chat-rs`, `rio`) uses the shared theme,
   with no private palettes or duplicated role mappings.
4. The installer's inner controls re-theme live while the operator edits the
   Desktop page, in step with rio's window chrome. The operator sees the
   selected theme/font/geometry on both rio chrome and the wizard's own
   widgets before committing.

### Non-goals

- No kernel, syscall, or storage changes.
- No new public Nix options; the existing `services.desktop` schema is the
  source of truth.
- No change to rio's existing config watcher/activation model; rio continues
  to own its richer watcher (launch metadata, assets, deferred activation).
- No rewrite of acme's Plan 9 fixed-cell font engine or chat-rs's text-bar
  rendering beyond selecting colors/geometry/font spec from the shared theme.
  Replacing chat-rs's bars with glyphs is a separate rendering task.

## 2. Current state (baseline `9baf6670`)

- `r9-desktop-config` already defines the complete `DesktopSettings` and
  `ResolvedDesktop` (30 `ColorRole`s, geometry, bevels, shadow, opacity,
  wallpaper, font, input). The appearance options added on 2026-12-23 are in
  `desktop_customization_leaves` and the wire codec.
- `rio/src/theme.rs` maps `ResolvedDesktop` to a 30-role `Theme` plus geometry
  and bevel helpers; `rio/src/gpui_compositor.rs` already consumes it. This is
  the closest existing model to the shared type.
- `rio` already has live reload (`ConfigWatcher` in `rio/src/config.rs`,
  `apply_activation` in `rio/src/desktop.rs`). Its `-c` config is pinned to
  `gen-0000/svc/desktop.cfg` in the installer session, and pinned configs only
  reload through rio's menu `Reload` today.
- `inst` has a private `Theme` in `inst/src/widget/render.rs`, hard-coded
  colors in `gui.rs`, and `TextPainter` in `inst/src/widget/text.rs` holding
  `&'static UiFont` loaded once by `r9-font::UiFont::active()`. Desktop control
  edits update `WizardCore`/emitted Nix only; nothing writes a live config or
  tells rio to reload.
- `acme` and `chat-rs` have hard-coded palette constants in
  `acme/src/gpui_view.rs` and `chat-rs/src/ui.rs`. Neither watches theme
  changes.
- `r9-gpui` itself has scene/presenter/window/event code but no theme module.
- `r9-desktop-config/CONTRACT.md` currently says `ResolvedDesktop` is "rio
  only"; that statement must be widened when `r9-gpui` consumes it.

### 2.1 Prerequisite from the pending installer branch

The local branch `fix/raspi4b-v3d-scanout` (based on this baseline) carries
commits that are not on `main`:

- `e549c772` adds the missing `apply_desktop_leaf` setters for the new
  `theme.window.*`, `theme.menu.*`, and `theme.scrollbar.*` options, plus
  per-list scrollbar/scaling for the Packages list.
- `165c124e` adds the hardware-aware contributor-default test.

Without those setters, the new leaves appear in the Desktop list but fail with
`unknown services.desktop leaf ...` when activated. Before or as part of W3,
rebase/cherry-pick the `inst` fixes onto the current baseline (or re-apply the
same changes) so the Desktop page can edit every leaf and reach all rows. Do
not land or push that branch without the owner's word.

## 3. Contracts (freeze before parallel work)

These interfaces are owned by the shared `r9-gpui` workstream (W1/W2). Other
workstreams code against them; a change is recorded here first.

### 3.1 Shared `Theme`

Location: `sys/src/lib/r9-gpui/src/theme.rs` (exported from `r9-gpui/src/lib.rs`).

```rust
pub struct Theme {
    // All 30 ColorRole values, or a Palette plus typed accessors.
    pub palette: r9_desktop_config::Palette,
    pub border_width: u32,
    pub window_corner_radius: u32,
    pub window_bevel: bool,
    pub menu_corner_radius: u32,
    pub menu_item_corner_radius: u32,
    pub menu_item_gap: u32,
    pub menu_item_inset: u32,
    pub menu_item_bevel: bool,
    pub menu_item_bevel_thickness: u32,
    pub scrollbar_track_corner_radius: u32,
    pub scrollbar_thumb_corner_radius: u32,
    pub shadow: Option<r9_desktop_config::ShadowSpec>,
    pub opacity_focused: u8,
    pub opacity_unfocused: u8,
    pub wallpaper: Option<r9_desktop_config::WallpaperSpec>,
    pub font: r9_desktop_config::FontSpec,
    pub true_color: bool,
    pub input: r9_desktop_config::InputSpec,
}

impl Theme {
    pub fn from_resolved(resolved: &ResolvedDesktop) -> Self;
    pub fn from_desktop(settings: &DesktopSettings) -> Self;
    pub fn load_active() -> Self;
    pub fn classic() -> Self;
    pub fn rgba(&self, role: ColorRole) -> Rgba;
    pub fn color(&self, role: ColorRole) -> Color; // 0xRRGGBBAA
    pub fn border(&self, focused: bool) -> Rgba;
    pub fn window_background(&self, focused: bool) -> Rgba;
    pub fn title_label(&self, focused: bool) -> Rgba;
    pub fn contrast_text(&self, background: Rgba) -> Rgba;
    pub fn bevel_highlight(c: Rgba) -> Rgba;
    pub fn bevel_shadow(c: Rgba) -> Rgba;
}

impl Default for Theme { /* classic */ }
```

- `Theme` derives `Clone, Debug, PartialEq, Eq` and uses only
  `r9-desktop-config` types (no guitools dependency).
- Add `r9-desktop-config = { path = "../r9-desktop-config", features = ["shell-ext"] }`
  to `r9-gpui/Cargo.toml`. `r9-desktop-config` has no dependencies, so there
  is no cycle.
- Move the shared color conversions (`to_draw_color`, straight-RGBA byte
  helpers, bevel helpers) from `rio/src/theme.rs` into `r9-gpui::theme`.
  App-specific wire byte orders (e.g. `paint_bgra`) stay in the app.
- `Theme::classic()` must equal the existing rio classic palette and geometry
  defaults, so rio's classic tests remain the compatibility oracle.

### 3.2 Live theme watcher

Location: `sys/src/lib/r9-gpui/src/theme/watch.rs` (or inside `theme.rs`).

- `Theme::load_active()` uses `r9_desktop_config::load_active_resolved()`
  (honors `R9_RIO_CONFIG`, otherwise `/cfg/r9/current`).
- `ThemeWatcher` watches either:
  - the active source (`R9_RIO_CONFIG` or `/cfg/r9/current` and its target
    `generations/<id>/svc/desktop.cfg`), or
  - an explicit path (used by the installer preview).
- API must allow a poll/tick call from an app's existing loop and a
  background-thread variant for blocking loops (acme/chat-rs):

```rust
pub struct ThemeWatcher { /* path/source, last bytes/revision, ... */ }
impl ThemeWatcher {
    pub fn active() -> Self;
    pub fn for_path(path: impl Into<String>) -> Self;
    pub fn poll(&mut self) -> Option<Theme>; // None when unchanged/invalid
}
```

- Invalid or partially written configs are ignored; the last good `Theme` is
  retained and a diagnostic is available for logging.
- Polling frequency/notification should be cheap; use `notify-r9` where a
  stat/Qid-version watcher fits, otherwise a short poll (e.g. 100–250 ms)
  driven off the app loop. No busy-wait and no allocation on every frame when
  unchanged.

### 3.3 Shared text/font painter

Location: `sys/src/lib/r9-gpui/src/text.rs` (moved/adapted from
`inst/src/widget/text.rs`; `r9-gpui` gains `r9-font` dependency).

- `TextPainter` owns a reloadable `UiFont` (owned `Rc<UiFont>`/`Arc<UiFont>`,
  not `&'static`) and a cached font key
  (`source/path/fallbacks/size/scale/line_spacing/padding/weight/antialias`).
- `ensure_font(&Theme)` / `set_resolved_font(&ResolvedDesktop)` rebuilds only
  when the key changes; on change it clears/replaces the glyph cache and bumps
  a font generation (`GlyphKey.font_id`), so old atlas tiles cannot collide.
- Metrics (`cell_width`, `cell_height`, `text_width`, `line_height`,
  `truncate_to_width`) become instance methods driven by the loaded font and
  `FontSpec`; static default helpers may remain for tests.
- `r9-font` adds `UiFont::from_resolved(&ResolvedDesktop)` /
  `from_font_spec(&FontSpec)`:
  - `Ttf`: load primary + fallback paths, configured size, antialias.
  - `Builtin`: preserve the current installer default (Hack/DejaVu TTF
    fallback, antialias on) so gen-0000 does not regress to 5×7 bitmap text,
    while still allowing size/scale/antialias changes.
  - `Plan9`: `r9-font` has no `.font` loader; fall back to the default UI TTF
    (or builtin) and surface a diagnostic. acme's own `AcmeFont` remains the
    Plan 9 `.font` loader for acme.
- Font scale mapping must preserve current defaults: baseline `shell.font.scale`
  is `2` in gen-0000; treat that as 1.0× UI metrics, and clamp extreme values
  so controls remain usable.

### 3.4 Installer live-preview contract

- **Preview path:** the installer session copies
  `/cfg/r9/generations/gen-0000/svc/desktop.cfg` to
  `/tmp/r9-inst-preview.cfg` and starts `rio -c /tmp/r9-inst-preview.cfg`.
  gen-0000's config stays untouched; preview is ephemeral.
- **Preview writer:** on every successful Desktop/Rio control change, initial
  GUI start, and `Reset desktop`, `inst` decodes the preview file (preserving
  `launch` metadata such as the `startupWindow` running `inst`), replaces
  `settings` with `core.desktop.settings`, encodes with
  `r9_desktop_config::encode`, and writes the preview path. Best-effort for
  GUI only; TUI/console ignores it.
- **Reload trigger:** add `reload` to rio's `wctl` verb language
  (`WctlVerb::Reload` parsed in `rio/src/wctl.rs`, handled in `desktop.rs` by
  calling `native.watcher.reload()` + `spawn_prepare(...)`, the same path as
  the menu `Reload`). Add `R9Window::reload_config()` in `r9-gpui` writing
  `reload\n` to the window's own wctl. `inst` calls it after writing the
  preview file.
- **Commit semantics:** preview never touches `/cfg/r9/current`, staged Nix,
  or gen-0000. `WizardCore` remains authoritative; Commit/Apply stages Nix
  and `r9-rebuild` writes the generation's `svc/desktop.cfg` as today. On
  Quit/Cancel or Reset, restore the preview from gen-0000 and reload.

## 4. App role mapping

All apps use shared `Theme` roles; no private palette constants. These mappings
are the intended semantics and should be encoded as functions/tests in each
app.

### 4.1 `inst` (installer widgets)

| Installer role | Shared role / derivation |
|---|---|
| `bg` | `WindowBg` |
| `sidebar_bg` | `TitleBg` |
| `panel` / `card` | `MenuBg` / `MenuItemBg` |
| `text` | `WindowFg` |
| `muted` | `TitleIdle` |
| `accent` | `FocusBorder` |
| `border` | `IdleBorder` |
| `selected_bg` / `focus_bg` | `SelectionBg` |
| `ok` | `MenuHover` |
| `warn` / error | `Sweep` |
| `danger_bg` / status tints | derived tint of `Sweep`/`MenuHover` over `WindowBg` |
| `input_bg`, header/editor surfaces | derived subtle tints from `WindowBg`/`IdleBorder`/`MenuBg` |
| on-accent text | `Theme::contrast_text(accent)` |

Geometry/effects: `panel_radius` ← `menu.cornerRadius`, `control_radius` ←
`menu.itemCornerRadius`, `item_gap`/`item_inset` ← `menu.itemGap`/`itemInset`,
`border_width` ← `theme.borderWidth` (clamped for inner controls),
scrollbar radii ← `scrollbar.trackCornerRadius`/`thumbCornerRadius`, shadow ←
`effects.dropShadow`, bevels ← `window.bevel.enable`/`menu.itemBevel.enable`.
Replace all hard-coded `gui.rs` color constants (`BG`, `SIDEBAR_BG`, `TEXT`,
`MUTED`, `ACCENT`, `BORDER`, `CARD_BG`, `CARD_SELECTED`, `OK`, `WARN`,
`ERROR_BG`, and inline `Color(...)` values) with theme fields.

### 4.2 `acme`

| Acme constant | Shared role |
|---|---|
| `TAG_BACK` | `MenuBg` |
| `TAG_HIGH` | `SelectionBg` |
| `TAG_BORD` | `IdleBorder` |
| `BODY_BACK` | `WindowBg` |
| `BODY_HIGH` | `SelectionBg` |
| `BODY_BORD` | `FocusBorder` |
| `TEXT` | `WindowFg` |
| `MOD_BUTTON` | `TitleFocused` |
| `COL_BUTTON` | `TitleBg` |
| `BORDER_COLOR` | `IdleBorder` |
| `COLUMN_BACK` | `WindowBgUnfocused` (or `WindowBg`) |

`AcmeGpuiView` holds a `Theme`; `build_scene` uses it for all fills,
scrollbar, selection and glyph colors. `AcmeFont` remains the Plan 9 `.font`
loader; when `Theme.font` is `FontSource::Plan9`, load its `path`; otherwise
retain the existing default/builtin face. A theme/font change rebuilds
`AcmeFont`, updates `layout.set_metrics`, and redraws.

### 4.3 `chat-rs`

| Chat constant | Shared role |
|---|---|
| `BG` | `WindowBg` |
| `SIDEBAR_BG` | `TitleBg` |
| `PANEL_BG` | `MenuBg` |
| `CARD_OTHER` | `MenuItemBg` |
| `CARD_SELF` | `SelectionBg` |
| `ACCENT` | `FocusBorder` |
| `MUTED` | `TitleIdle` |
| `TEXT` | `WindowFg` |
| `BORDER` | `IdleBorder` |
| `DANGER` / `DANGER_TEXT` | `Sweep` and derived tint/contrast |
| `INPUT_BG` | derived subtle surface tint |

Radii/border widths use shared geometry. `ChatWorkspace` accepts/holds a
`Theme` (classic default for headless tests); `build_scene` uses it.

### 4.4 `rio`

Already maps all roles/geometry; replace `rio/src/theme.rs`'s duplicate
`Theme` with `r9_gpui::theme::Theme`. Keep rio's `ConfigWatcher` and
`apply_activation`; on activation build the shared `Theme` from
`ResolvedDesktop`. Existing `rio/tests/theme.rs` and `gpui_theme.rs` become
the classic/custom-palette compatibility tests for the shared type (or move to
`r9-gpui` and keep thin rio assertions).

## 5. Concurrent workstreams

Each workstream gets its own branch/worktree off `main` (or the agreed
integration tip) and owns its files until integration. Do not edit another
workstream's files; if a shared file must change, update this plan's contract
section and coordinate first.

### W0 — Coordination / prerequisites (owner: lead agent)

Files: none initially; may touch `sys/src/libstd_r9/examples/inst/**` only to
rebase/cherry-pick `e549c772`/`165c124e` before W3 starts.

- Confirm baseline `git fetch origin`, worktree at a short path.
- Decide how to bring the pending `inst` fixes (`e549c772`, `165c124e`) onto
  the integration tip (rebase branch, cherry-pick, or re-apply) without
  disturbing raspi4b commits.
- Freeze the §3 contracts and publish this doc's paths/branches.
- Acceptance: all workstreams can compile against the frozen signatures.

### W1 — Shared theme type and mapping (blocks W4/W5/W6 styling)

Files owned:
- `sys/src/lib/r9-gpui/src/theme.rs` (new)
- `sys/src/lib/r9-gpui/src/lib.rs` (export only; coordinate)
- `sys/src/lib/r9-gpui/Cargo.toml` (add `r9-desktop-config`, `shell-ext`)
- `sys/src/lib/r9-gpui/tests/theme.rs` (new)
- `sys/src/lib/r9-desktop-config/CONTRACT.md` (widen "rio only" statement)

Deliverables:
- `Theme` per §3.1 with `from_resolved`, `from_desktop`, `load_active`,
  `classic`, role/geometry accessors, contrast and bevel helpers.
- Tests: all 30 roles from a distinct palette; classic parity with
  `Palette::preset(Plan9Classic)` and existing rio `NATIVE` constants; dark and
  light presets; geometry/bevel/radius mapping; `from_desktop` round trip.
- No app edits.

### W2 — Live theme watcher and shared text/font (parallel after W1 interface)

Files owned:
- `sys/src/lib/r9-gpui/src/theme/watch.rs` (or `theme/watcher.rs`)
- `sys/src/lib/r9-gpui/src/text.rs` (new, adapted from inst)
- `sys/src/lib/r9-gpui/src/lib.rs` (exports)
- `sys/src/lib/r9-gpui/Cargo.toml` (add `r9-font` if not in W1)
- `sys/src/lib/r9-font/src/lib.rs` (add `UiFont::from_resolved` /
  `from_font_spec` and metric API)
- `sys/src/lib/r9-gpui/tests/theme_watch.rs`, `tests/text.rs` (new)
- `sys/src/lib/r9-font` tests

Deliverables:
- `ThemeWatcher` per §3.2; tests with explicit temp path and active-pointer
  resolution; unchanged/invalid config keeps last good theme.
- `TextPainter` per §3.3; tests for default Hack/DejaVu fallback, TTF path
  selection, antialias, scale/size metrics, glyph-generation invalidation.
- No app edits.

### W3 — Installer live preview pipeline and inner-control theming

Depends on: W1/W2 interfaces; W0 prerequisite fixes.
Files owned:
- `xtask/fixtures/root/rc/lib/rcmain` (preview copy + rio `-c` path)
- `sys/src/libstd_r9/examples/r9-rebuild/tests/installer_routing.rs` (or
  `installer_routing.rs`; update the session string assertion)
- `sys/src/libstd_r9/examples/rio/src/wctl.rs` + `desktop.rs` (add `reload`
  wctl verb handling)
- `sys/src/lib/r9-gpui/src/window.rs` + `wsys.rs` (add `reload_config`)
- `sys/src/libstd_r9/examples/inst/src/gui.rs`,
  `inst/src/widget/render.rs`, `inst/src/widget/flow.rs`,
  `inst/src/widget/text.rs` (migrate to shared Theme/TextPainter; remove
  private Theme/constants), `inst/tests/gui.rs`, `inst/tests/model_catalog.rs`
- `inst/src/lib.rs` or new `inst/src/preview.rs` (preview config writer)

Deliverables:
- rcmain copies gen-0000 desktop.cfg to `/tmp/r9-inst-preview.cfg` and launches
  rio with it; no gen-0000 mutation.
- `inst` writes preview config on desktop/rio edits, GUI start, and Reset;
  preserves launch metadata; best-effort; restores preview on Quit/Reset.
- rio `wctl reload` triggers the same reload path as menu `Reload`;
  `R9Window::reload_config()` writes it.
- Inst inner controls use shared `Theme` + `TextPainter` and refresh on every
  edit/next frame; layout follows font metrics with sane clamping.
- Tests: preview encode/decode preserves launch; wctl parse/reload; mock
  wsys/backend reload call; live theme switch changes scene colors; live font
  change changes metrics/tiles; all leaves including new geometry options
  activate and validate; default classic `builtin` font keeps Hack look.

### W4 — rio migration to shared theme

Depends on: W1.
Files owned:
- `sys/src/libstd_r9/examples/rio/src/theme.rs` (reduce to re-exports or remove)
- `sys/src/libstd_r9/examples/rio/src/gpui_compositor.rs`
- `sys/src/libstd_r9/examples/rio/src/desktop.rs` (imports/use)
- `sys/src/libstd_r9/examples/rio/tests/theme.rs`,
  `tests/gpui_theme.rs` (update imports/assertions)
- any other rio imports of `crate::theme`

Deliverables:
- rio uses `r9_gpui::theme::Theme`; no duplicate role/geometry struct.
- Existing live appearance/reload behavior unchanged; classic parity tests
  green; dark/light and geometry tests green.
- No changes to rio's `ConfigWatcher` semantics.

### W5 — acme theming and live refresh

Depends on: W1/W2.
Files owned:
- `sys/src/libstd_r9/examples/acme/src/gpui_view.rs`,
  `acme/src/app.rs`, `acme/src/main.rs` (theme/font/watcher wiring)
- `acme/src/layout.rs` if metrics/font refresh touches layout
- `acme/tests/gpui.rs`, `acme/tests/app.rs` (theme assertions/update)
- `acme/Cargo.toml` only if direct `r9-desktop-config` needed (prefer using
  `r9_gpui::theme` types)

Deliverables:
- `AcmeGpuiView` holds shared `Theme`; all hard-coded colors removed.
- `App` accepts a theme/font; on theme change updates view/theme, rebuilds
  `AcmeFont` if font spec changed, updates `layout.set_metrics`, redraws.
- Main loop wakes on theme config change (watcher thread or poll tick sending
  `Input::Changed`/`Input::Theme`).
- Tests: classic/dark/light scene colors from theme; live theme switch;
  font change updates metrics and redraw; existing chord/scroll tests pass.

### W6 — chat-rs theming and live refresh

Depends on: W1/W2.
Files owned:
- `sys/src/libstd_r9/examples/chat-rs/src/ui.rs`,
  `chat-rs/src/main.rs`, `chat-rs/src/lib.rs`
- `chat-rs/tests/ui.rs`

Deliverables:
- `ChatWorkspace` holds/accepts shared `Theme`; all hard-coded palette
  constants removed; radii/borders from theme.
- `show_gui` loads active theme and watches for changes (or exposes a
  redraw/tick path) so the GUI updates live; headless `build_scene` uses a
  deterministic default/classic theme.
- Tests: scene colors under classic/dark/light; theme switch changes scene;
  existing chat tests pass. No requirement to replace text bars with glyphs.

### W7 — Integration, gates, records (lead)

- Rebase workstream branches onto integration tip; resolve only contract
  conflicts.
- Run host tests per crate (see §6); run the desktop appearance/live gates and
  any affected boot gates.
- Record evidence under `target/gates/`; update `docs/rio-appearance-config`
  execution/records only where the new shared-theme work changes them; do not
  rewrite owner decisions.
- Update `r9-desktop-config/CONTRACT.md` and any stale HowItWorks/codebase map
  lines about per-app palettes.

## 6. Build and test commands

Run from the crate directories (all are standalone workspaces unless noted):

```sh
# shared library
cd sys/src/lib/r9-gpui && cargo test
cd sys/src/lib/r9-font && cargo test
cd sys/src/lib/r9-desktop-config && cargo test

# apps
cd sys/src/libstd_r9/examples/rio && cargo test
cd sys/src/libstd_r9/examples/inst && cargo test
cd sys/src/libstd_r9/examples/acme && cargo test
cd sys/src/libstd_r9/examples/chat-rs && cargo test

# std cross-build / kernel binaries (per arch as needed)
cargo xtask std --arch amd64 --program inst
cargo xtask std --arch arm64 --program inst
# and likewise for acme, chat-rs, rio
```

For gates/evidence use the repo's existing `nix run .#...` / `R9_GATE_OUT=...`
patterns; keep evidence untracked under `target/gates/`. Do not run `nix build
.#<app>` for flake apps (see existing gate memory/records).

## 7. Risks and decisions to preserve

- **Classic look changes in apps.** `plan9-classic` is rio's palette; migrating
  inst/acme/chat-rs to shared roles replaces their hand-picked colors with the
  classic palette. That is intended consistency; update app tests/baselines. If
  an app needs a distinct default, encode it as an explicit mapping from shared
  roles, never a private palette.
- **Installer default font.** gen-0000 has `shell.font.source=builtin`; do not
  let strict mapping switch the wizard to 5×7 bitmap text. Preserve the
  existing Hack/DejaVu fallback for `builtin` and keep antialias behavior until
  the fixture/config explicitly changes.
- **Preview must not mutate gen-0000.** Use `/tmp/r9-inst-preview.cfg`; restore
  on quit/reset; commit only via `WizardCore`/`r9-rebuild`.
- **Pinned rio reload.** `rio -c` to a non-current path is `Selection::Pinned`;
  it does not poll. The explicit `wctl reload` verb is required for instant
  preview. Keep rio's menu `Reload` and `FollowCurrent` behavior unchanged.
- **Dependencies.** `r9-gpui` gains `r9-desktop-config` (no deps) and, for
  shared text, `r9-font` (depends on `r9-desktop-config`/fontdue). No cycle;
  verify both kernel/std cross-builds still succeed.
- **Font/layout.** Changing font size/scale affects row heights, wrapping and
  hit rectangles. Compute layout from painter metrics every frame and clamp
  effective scale; do not leave static `CELL_W`/`CELL_H` constants in layout
  paths.
- **Contract text.** Widening `ResolvedDesktop` from "rio only" to shared
  `r9-gpui` consumers is a contract-doc edit, not a wire/option change; no
  `desktop.cfg` version bump.
- **Owner rules.** `#![forbid(unsafe_code)]` in crates touched; no new
  syscalls; no AI attribution in commits; no push without the owner's word; a
  `port/src/**` diff (none expected) requires owner review; red → change →
  2× green; evidence under `target/gates/`.

## 8. Definition of done

1. `r9-gpui` exposes shared `Theme`, `ThemeWatcher`, and shared `TextPainter`
   with host tests green.
2. `rio`, `inst`, `acme`, and `chat-rs` build and pass host tests using
   the shared theme; no private palette constants remain in their scene code.
3. Desktop page edits every existing/new `services.desktop` leaf; changing
   colors/theme/geometry/font re-themes both rio chrome and the installer's
   inner controls live via the preview config + `wctl reload` path.
4. Preview does not alter gen-0000 or staged/committed configuration; quit and
   reset restore the preview cleanly.
5. `r9-desktop-config/CONTRACT.md` reflects shared consumption; evidence and
   records are updated; no kernel/syscall changes.
