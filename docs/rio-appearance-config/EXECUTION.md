# Rio appearance configuration — execution record

- **Executed:** 2026-12-23 on the Linux x86_64 KVM host
- **Branch / worktree:** `feat/rio-appearance-config` in `/home/req/code/wt-rio-appearance`
- **Baseline grounded:** main at `46cedab2` (4 commits ahead of the plan's
  `2cee0d2c` baseline; `sys/src/lib/r9-desktop-config`,
  `sys/src/lib/r9-nixcfg`, `nix/modules/r9/desktop-apps.nix`, rio, wsys,
  V3D/GPUI and the parity gate matched the plan's paths and shapes; the
  `docs/examples/` directory did not exist and was created).
- **Implementation commit:** see "Commits" below (this record is committed
  separately from the implementation).

## Commits

In order on `feat/rio-appearance-config` (none pushed, main untouched):

- `0aa9ac3f` `desktop-config: add rio appearance geometry options and parity`
  — Phase A: contract/schema/codec/resolve, Nix + Rust option parity, fixtures,
  examples, `CONTRACT.md`, generated option reference.
- `4cabdff2` `rio: rounded geometry, bevels and shared menu layout across renderers`
  — Phases B/C: shared geometry, software compositor, wsys, V3D, GPUI
  compositor, appearance tests, operator guide.
- `2bbb1f5c` `rio: clip V3D text primitives to rounded shapes; add live appearance gate config`
  — V3D conservative rounded clipping for text/selection/caret plus the
  appearance live gate node modules and configuration.
- `f466884a` `gate: slim the appearance live-gate desktop package set` —
  slim package set for the appearance evidence image.
- `c70b4e72` `gate: add the live appearance tail and pixel helper` — the
  live gate driver and pixel probe helper. This is the implementation/gate
  revision the evidence runs correspond to (the evidence runs used the same
  tree content; this file is a follow-up documentation commit).

## Phase A — contract, schema, parity

Implemented under `services.desktop.theme`:

- `window.cornerRadius` (0…256, default 0), `window.bevel.enable` (default
  false; requires `borderWidth >= 2`)
- `menu.cornerRadius` (0…64), `menu.itemCornerRadius` (0…32),
  `menu.itemGap` (0…16), `menu.itemInset` (0…16),
  `menu.itemBevel.enable` (default false), `menu.itemBevel.thickness` (1…8,
  default 1)
- `scrollbar.trackCornerRadius` (0…32), `scrollbar.thumbCornerRadius` (0…32)
- `colors.menuItemBg` (null or `#RRGGBB`/`#RRGGBBAA`; null inherits the
  resolved `menuBg`; every preset table gives it the same value as `menuBg`)

New codes `E_DESKTOP_RADIUS`, `E_DESKTOP_MENU_LAYOUT`, `E_DESKTOP_BEVEL`; the
window bevel/border-width cross-check is `E_DESKTOP_BORDER` at
`theme.borderWidth`. Validation order is: existing `theme.borderWidth`, then
window radius, menu radius, item radius, gap, inset, item bevel thickness,
track radius, thumb radius, window bevel/border cross-check, then drop shadow
(the pre-existing checks keep their relative order).

Wire (`version=1`, unchanged): the ten new scalars are optional and omitted at
their classic defaults; `theme.colors.menuItemBg` is optional and omitted when
null. Classic `desktop.cfg` fixture remains byte-identical; explicit default
values decode to defaults and re-encode as omission. Headerless legacy files
reject the new keys.

Fixtures added under `gates/nixcfg/fixtures/` (valid modern/modern-3d/all,
bounds min/max updates, 19 negative fixtures, 10 isolated type/unknown-key
fixtures) and `sys/src/lib/r9-desktop-config/fixtures/example-modern*.cfg`.
`docs/r9-nix-options-reference.md` regenerated with
`R9_UPDATE_OPTION_DOCS=1`.

## Phase B/C — geometry, rendering, interaction

- Shared radius clamping (`min(r, floor(w/2), floor(h/2))`), inner radius
  `max(outer - borderWidth, 0)`, pixel-centre rounded containment/row spans,
  bevel side classification, `MenuLayout`, and a rounded-occlusion cover
  helper live in `rio/src/geometry.rs`.
- Software compositor (`effects.rs`): rounded fills, rounded border rings,
  beveled border bands/faces, rounded shape clips for bodies/tiles, rounded
  shadow masks and footprint knock-out. Classic radius-0 paths delegate to the
  original fills/borders, keeping classic pixels identical.
- `WindowGeometry` is radius-aware; `Window`/`WindowManager` carry the
  resolved radius; rounded windows exclude transparent outer corners from
  `hit_test` and pointer routing while retaining arc grab regions.
- One `MenuLayout` drives menu placement/clamping, outer rect, item paint/hit
  rectangles, text placement, hover/activation, gaps/insets, outer/item radii
  and independent item bevels. `menuItemBg` resolves to the item face.
- Scroll track/thumb rounding is paint-only; thumb geometry, wheel routing and
  scroll calculations are unchanged.
- wsys themed compositor, `gpui_compositor`, and `v3d_present` all consume the
  resolved geometry/bevel/menu fields; V3D live GUI pixels are masked to the
  rounded inner shape and V3D text/selection/caret primitives are clipped
  conservatively to the rounded inner shape.
- Tests added in `rio/tests/appearance.rs` (10 tests: classic radius-0 pixels,
  clamping/inner radius, bevel orientation/colors, borderless clipping, menu
  gaps/insets/pills/radii, item bevel thickness 1/8 and independent radii,
  rounded input corners, rounded scrollbars/wheel parity, rounded shadows, live
  style switch/rollback pixel restoration, presenter damage on style switch),
  plus `wsys_style.rs`, `gpui_theme.rs`, and `v3d_present.rs` semantic tests.

## Verification (host)

All commands run in `/home/req/code/wt-rio-appearance` unless noted.

- `cargo test --manifest-path sys/src/lib/r9-desktop-config/Cargo.toml` —
  green: 1 active, 9 binding, 20 codec, 11 resolve, 12 startup, 15 validate.
- `cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml` — green:
  167 lib, 28 desktop, 11 emitter/other, 6 options, 16 parity/other, 1 doc.
- `cargo test --manifest-path tools/nixcfg-parity/Cargo.toml` — green:
  1 lib, 8 desktop_content, 5 options, 7 parity (including
  `nix flake check --no-build`).
- `cargo test --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml` —
  green: all 30 test binaries (including 37 unit tests, 10 appearance, 12
  wsys_style, 12 gpui_theme, 24 desktop_integration, 38 window, etc.).
- `cargo clippy --all-targets` for `r9-desktop-config`, `r9-nixcfg`,
  `tools/nixcfg-parity`, and `rio` — no errors. Remaining warnings are
  pre-existing (e.g. `r9-9p` unused items, `windev`/`windev_extended` style
  warnings, `r9-desktop-config` `startup.rs` collapsible-if, `active` test
  PathBuf lint, `nixcfg` hardware test borrowed expression, and rio's existing
  clippy lints in `v3d_present`/`windev`/`window`/`desktop`).
- `cargo xtask check` — green.
- `cargo xtask test` — **control note:** with the shared
  `CARGO_TARGET_DIR=/home/req/code/r9/target` the two `mkpaqfs` tests fail
  because they expect `tools/r9-mkpaqfs/target/release/r9-mkpaqfs`; this is a
  target-dir environment effect, not a code failure. The unshared
  `env -u CARGO_TARGET_DIR cargo xtask test` run is recorded below (see
  "xtask test control").
- `cargo xtask std --arch x86-64 --program rio` — built
  `target/std/x86_64/rio.elf` (3,938,880 bytes).
- `cargo xtask std --arch aarch64 --program rio` — built
  `target/std/aarch64/rio.elf` (4,140,664 bytes).
- `nix flake check --no-build` — green (also exercised by the parity test).

### xtask test control

`env -u CARGO_TARGET_DIR cargo xtask test` was run without the shared target
directory; it completed with exit status 0 and no `FAILED`/`test result:
FAILED` lines across the workspace, std-example (`target/test-user`) and
xtask test suites (the two `mkpaqfs` tests pass when the target directory is
not overridden).

## Live desktop evidence (Linux x86_64 KVM)

The live gate is `gates/nix/desktop-appearance-x64.nix` (x86_64 desktop node
on the GL/Venus GTK venue, prebuilt root image, one boot). It drives the seat
through QMP keyboard/tablet input, captures GTK GL window grabs, samples
guest pixels with `gates/x86_64/desktop-appearance-evidence.py`, and records
state (window list, focus, outer rect, scroll file, rio PIDs, shell PID).

### Pre-existing venue blockers and controls

1. **`boot-activate` r9nvram unlock failure (pre-existing on main).** The
   stock desktop node uses `boot.nvram.partition = "/dev/sdC0/r9nvram"`; on
   this image `/dev/sdC0` does not exist and boot-activate fails before the
   desktop starts (repeating `fbcons: '/bin/fbcons' file does not exist`).
   Control evidence: `target/gates/rio-appearance/2026-12-23-control-nvram/`
   (`launcher.log`, `rio-appearance-boot1.log`). The appearance gate's base
   node sets `boot.nvram.partition = "ram-ephemeral"` (the vault is unrelated
   to appearance) and uses a slim desktop package set; the same failure is
   also the standing red recorded on main's launch-base gates.
2. **In-guest generation writes.** `r9-rebuild switch --config` in the guest
   writes a ~577 MiB generation into the Fossil root (the desktop role's
   package set). While rio's config-probe thread polls `/cfg/r9/current`,
   this hits a pre-existing x86_64 kernel panic at
   `x86_64/src/proc.rs:4440` (`mnt contention wait with no current process`)
   with smp=2, and a non-completing/slow loop with smp=1. To obtain the live
   session evidence without weakening the appearance checks, generations
   `gen-0002` (modern flat) and `gen-0003` (modern 3D pills) were staged on
   the host with the same `r9-rebuild` binary from the staged
   `/cfg/r9/m.nix` and `/cfg/r9/p.nix` files into an extracted copy of the
   image stage, then packed into a prebuilt root image with the image
   builder's `mkfossil`:
   - extracted `/nix/store/18j8lr6hhrma8ns56sf2902jgji17gii-r9-image-stage-amd64-desktop-base-0/stage.tar`
     to `/tmp/r9root.*`
   - `cargo run --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml -- build --config <root>/cfg/r9/m.nix --arch amd64 --root <root>`
   - same for `p.nix` -> `gen-0003`
   - `mkfossil --from <root> --out target/gates/rio-appearance/prebuilt/root.img --size-mib 8192 --budget-mib 128 --verify`
   The gate boots `--set venue.rootImage=.../prebuilt/root.img` and performs
   the live transitions with
   `r9-rebuild rollback --to gen-0002 --root / --apply`,
   `--to gen-0003`, and `--to gen-0001` (the resident supervisor's SWITCH
   path; rio follows `/cfg/r9/current` live without restarting). This is a
   **deviation from the plan's `r9-rebuild switch --config` command** caused
   by the pre-existing kernel/devmnt contention defect; the generation
   content and desktop.cfg are produced by the same `r9-rebuild` evaluator.
3. **V3D hardware unavailable in the venue.** rio logs
   `v3d unavailable on /dev/gpu and #G; using /dev/draw software presenter`
   in this venue, so the live visual evidence is the native software
   presenter. V3D/GPUI scene semantics are covered by the host scene/primitive
   tests (`v3d_present` and `gpui_theme`).
4. **Venue scanout-start flake.** On one run-2 attempt the boot log's initial
   scanout line was 640x480 instead of 1024x768 (the pixel probes and
   calibration still passed at 1024x768); the clean rerun recorded 1024x768.
   This is the existing GTK/virtio-gpu scanout-start flake. To leave two
   strictly consecutive passing runs after that intervening failed attempt,
   Run 3 was executed immediately after Run 2 and passed cleanly.

### Commands and results

All runs were executed with:

```sh
R9_GATE_OUT=<evidence dir> nix run .#r9-vm -- \
  --set venue.rootImage=/home/req/code/wt-rio-appearance/target/gates/rio-appearance/prebuilt/root.img \
  --run-dir <evidence dir>/run gates/nix/desktop-appearance-x64.nix
```

- **Run 1** (`target/gates/rio-appearance/2026-12-23-run1`): `RIO-APPEARANCE-PASS`,
  wall clock 969s. `run/appearance/meta.txt` records:
  - classic: corner/top `#55AAAA`, desktop `#777777`;
  - modern flat: corner has no `#65C5BB`/`#22262D` (shadowed desktop), top
    border `#65C5BB`, desktop `#181B20`, drop shadow below window present;
    menu hover face `#28665F`, gap `#1B232B`, normal item `#273139`, rounded
    menu corner without border/bg; gap click closes the menu;
  - modern 3D pills: corner desktop `#181B20` without border, top bevel
    `#9BD9D3`, top base `#65C5BB`, bottom bevel `#42807A`; hovered pill face
    `#34766E`, its highlight `#7BA6A1`/shadow `#224D48`; gap `#182129`;
    normal pill `#303D47`, its highlight `#788187`/shadow `#1F282E`; menu
    border `#65C5BB`, rounded corner `#181B20`; gap click closes the menu;
  - corner drag from the rounded transparent bottom-right corner leaves the
    window rect unchanged (`state_before_vs_pills-after-corner-drag=same`);
  - rollback: classic colors restored, `diff_classic_rollback_outside_shell=0`,
    `scroll_unchanged=1` (scroll file `1`);
  - every state compare (`flat`, `flat-after-menu`, `pills`,
    `pills-after-menu`, `pills-after-corner-drag`, `back`) reports `same` for
    seat id, shell pid, focus (`current`), outer rect, window list `1 2`,
    scroll file, and the rio PID set
    `8 75 76 77 78 80 81 82 84 86 87 93 94` (rio was not restarted).
- **Run 2** (`target/gates/rio-appearance/2026-12-23-run2`): `RIO-APPEARANCE-PASS`,
  wall clock 558s; same pixel/state/diff results, including
  `diff_classic_flat=3136559`, `diff_flat_pills=718045`,
  `diff_pills_rollback=3098084`, `diff_classic_rollback_outside_shell=0`,
  `scroll_unchanged=1`, and the identical rio PID set.
- **Run 3** (`target/gates/rio-appearance/2026-12-23-run3`): `RIO-APPEARANCE-PASS`,
  boot wall clock 523s, run immediately after Run 2 (the two consecutive
  passing runs). Same pixel/state/diff results:
  `diff_classic_flat=3136559`, `diff_flat_pills=718045`,
  `diff_pills_rollback=3098084`, `diff_classic_rollback_outside_shell=0`,
  `scroll_unchanged=1`; every state compare `same` (seat `1`, shell `79`,
  focus `current`, outer rect `85 77 767 537`, window list `1 2`, scroll `1`,
  rio PID set `8 75 76 77 78 80 81 82 88 90 91 97 98`, a different but stable
  set within the run because the preceding docs commit changed the flake
  source hash and rebuilt the kernel/initrd).

Grabs and state/meta files are under each run's `run/appearance/` directory
(`classic.ppm`, `flat*.ppm`, `pills*.ppm`, `rollback.ppm`, `meta.txt`,
`state-*.txt`, `switch-*.txt`); the serial captures are the run's
`rio-appearance-boot1.log`.

## Classic pixel and wire compatibility

- `r9-desktop-config` classic fixture is byte-identical (`defaults_match_fixture`,
  `design_example_matches_fixture`); optional new keys omit at defaults and
  explicit defaults re-encode as omission.
- Rio host test `radius_zero_classic_pixels_are_unchanged` compares a full
  classic frame against an explicit all-zero appearance style (byte-for-byte),
  and `live_style_switch_and_rollback_preserve_session_and_restore_pixels`
  compares the classic frame before and after modern switch/rollback
  (byte-for-byte).
- Live rollback restores classic pixels outside the typed-into seat window
  (`diff_classic_rollback_outside_shell=0`) and classic border/desktop probes
  match `#55AAAA`/`#777777`.

## Limitations / follow-ups

- The live desktop evidence was produced on x86_64 Linux/KVM only; aarch64
  was host-built (`cargo xtask std --arch aarch64 --program rio`) and covered
  by host tests/parity, not by an aarch64 live desktop run (plan 09-14's
  aarch64 host).
- Live switches used prebuilt generations and `r9-rebuild rollback --to`
  rather than `r9-rebuild switch --config` in-guest, because of the
  pre-existing x86_64 devmnt contention panic/slow path during large
  generation writes; fixing that kernel defect is a follow-up outside the
  appearance work.
- The venue used the software `/dev/draw` presenter (V3D hardware reported
  unavailable); V3D/GPUI rendering semantics are covered by host scene tests,
  not live GPU pixels.
- The stock x86_64 desktop node's `boot.nvram.partition=/dev/sdC0/r9nvram`
  boot failure is pre-existing; the evidence gate overrides it to
  `ram-ephemeral`.
