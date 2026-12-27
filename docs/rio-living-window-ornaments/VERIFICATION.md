# Rio Living Window Ornaments — Verification and Evidence Ledger

**Current status:** host implementation complete (O0–O5 H/static evidence, affected checks twice, worker worktrees pruned); QEMU Q evidence wired but pending execution in this venue; O6 physical gates pending/scope-pending
**Code status:** `rio/src/ornament/**` core + all four themes; production CPU/V3D/Mali wiring, scheduler, live activation and full-frame oracles integrated on `feat/rio-living-window-ornaments`
**Physical status:** no ornament-specific physical V3D/VOP2/Mali evidence exists; QEMU gate work is wired under O5 (`Q` evidence class only when actually run, not claimed here)

This file is an execution ledger, not a claim of completion. The integration lead updates it after every integrated phase with exact commit IDs, commands, results, and limitations.

## 1. Evidence classes

| Class | Meaning | What it can prove | What it cannot prove |
|---|---|---|---|
| **H — host** | Rust unit/integration tests, in-memory surfaces, mock V3D/Mali devices | Lifecycle, configuration, primitive order/clips, CPU pixels, scene structure, scheduler contracts | Real device scanout, hardware vsync, physical performance |
| **D — device/packet** | `/dev/draw`, publication, readback, or command-packet oracles | Actual userspace protocol bytes and operation order | Physical display correctness unless the venue explicitly includes it |
| **Q — QEMU** | Booted r9 on x86_64 and aarch64 with framebuffer/`/dev/screen` evidence | Cross-architecture integration and real rio event/configuration flow in the emulated venue | Orange Pi VOP2, V3D, or Mali hardware |
| **P — physical** | Named Orange Pi/board/backend run with logs, captures, and timings | Real backend presentation, release/vsync behavior, tearing/staleness, practical performance | A backend not actually exercised |

Never promote H, D, or Q evidence to P. Production Mali remains fail-closed unless its real display backend is available and exercised.

## 2. Acceptance matrix

| Gate | Required scenarios | Minimum evidence | Status / link |
|---|---|---|---|
| **G0 baseline** | Existing rio, desktop-config, nixcfg, and full-scene checks; production presenter map; worktree inventory | H + recorded baseline | PASS (H/docs) — §10 |
| **G1 configuration** | Disabled defaults; every enum; dwell/tick boundaries; invalid values; unknown/duplicate keys; old fixture byte stability; v1 round trips; canonical JSON; registered Nix/Rust fixture catalogs; real Nix/r9-nixcfg parity; option audit; enabled `ornaments.enable` fixture producing `desktop.cfg`; legacy rejection of customization | H, plus real `nix eval` parity where supported | PASS (H + real Nix parity) — O1 rows; run1/run2 §11 |
| **G2 lifecycle** | Add/remove; empty desktop; dwell boundary; move/resize by mouse and native `wctl`; sweep start/end; hide/unhide; close; workspace/sticky changes; label-driven theme; config reload; stale-node removal; focus/content/cursor/restack events preserve generator incarnation, progress, per-window quads, ornament revision, and deadlines unless a pillar ledge actually changes | H | PASS (H) — O3 `3067ea1e` tests/full_frame/ornament_integration/reload/scheduler |
| **G3 generators** | All growth stages and maturity for moss, pillars, serifs, filigree; deterministic seed; cached output equals a freshly replayed generator at the same logical timestamp; finite coordinates/widths; moss border/mushroom/vine, pillar column, serif plate/path, filigree point/tendril/grid, and quad caps checked before allocation; per-window and aggregate byte accounting; no own-outer-rectangle intrusion; screen clipping | H | PASS (H) — theme suites 12/10/8/9 + manager/raster tests |
| **G4 pillar dependencies** | Screen-bottom and window ledges; only visible stationary lower windows; lower-window move/hide/close/workspace change revalidates upper pillars | H | PASS (H) — ornament_pillars + ornament_manager |
| **G5 scheduling** | No frame before dwell; changed tick requests one frame; unchanged timeout requests none; late tick is bounded; mature/disabled/hidden states add no ornament deadline; `vineSway=true` is explicitly periodic | H | PASS (H) — ornament_scheduler + stress tests + unit manager tests |
| **G6 CPU full scene** | Production `FullScenePresenter`; after-shadow/before-border/body order; overlap/occlusion; GUI holes; menu/sweep; pointer-only frames; removed art; empty scene; alternating disjoint updates; fresh-oracle pixel equality | H + D where existing redraw oracles apply | PASS (H; existing redraw/premultiply D oracles unchanged) — full_frame/ornament_integration/reload |
| **G7 hardware scene construction** | V3D/Mali `Scene` contains the same ordered clipped quads; existing r9-gpui oracle pixels exactly match canonical CPU ornament pixels for opaque and overlapping translucent quads; ornament revision defeats stale pointer-only base reuse; exactly one `presenter.render`; no new path primitive, atlas ownership, or presentation route | H mocks + host full-scene oracle | PASS (H mocks + host oracle) — O4 `b148c940`, ornament_gpu 6/6 + V3D/Mali mock tests |
| **G8 input and client compatibility** | No ornament hitboxes; hit tests unchanged at exterior points; `/dev/wsys` geometry and client coordinates unchanged; console/GUI interiors unchanged except legitimately occluded by a higher window's exterior art | H + D/Q | PASS (H); Q interior-CRC gate wired, Q run pending |
| **G9 sustained load** | Four themes, overlapping windows, text and GUI updates, sweep/resize, config churn, atlas eviction, reset/fallback/recovery; oversized grid rejection; more than 32 ornament-eligible windows; low-/zero-quad generators exhausting aggregate memory/grid budgets; deterministic Z-order admission, affected-only shedding, coalesced fixed diagnostics and no timer retry; resource_stats remains within every cap; p50/p95/p99 frame/tick/raster timings | H; Q where practical | PASS (H; host CPU/V3D/Mali mocks; physical/Q pending) — ornament_sustained_load 8/8 twice, §6 metrics |
| **G10 symmetric QEMU** | Four labeled stationary windows; before-dwell/growing/mature/after-move captures; disabled control; interior CRC; full-frame oracle; x86_64 and aarch64; registered flake app/full-gate entry | Q | Wired + host H checks pass (`a9f4f8b8`, §4); Q run pending (not executed in macOS venue) |
| **G11 physical display** | Orange Pi 5 Pro CPU full upload + VOP2 complete flip and real-backend/fail-closed Mali; order/clips/release/vsync, sustained input, physical pixel rules, no stale art/tearing/double presentation. V3D is scope-pending and requires an explicit owner decision before any Raspberry Pi run | P for authorized venues | Orange Pi pending; V3D scope-pending; Mali production backend unpublished/fail-closed |
| **G12 hygiene** | Affected tests twice after final integration; cross-builds; docs match behavior; no unsafe additions; worker worktrees clean/reachable and removed; logs bounded | H/P as applicable | PASS (H/static) — run1/run2 §11; no unsafe additions; worker worktrees pruned after clean/reachable verification |

## 3. Required negative tests

At minimum, prove rejection or safe shedding for:

- zero, negative, overflowing, or otherwise out-of-range growth timing values at the configuration layer;
- unknown theme/ledge/fade strings and duplicate/unknown wire keys;
- non-finite path coordinates/widths, degenerate rectangles, inverted/off-screen rectangles, and excessive point/tendril/primitive counts;
- grid dimension/byte multiplication overflow, an over-budget occupancy grid, or any dimension-derived moss/pillar/theme collection allocating before its budget check;
- low-/zero-quad generators exceeding per-window or aggregate memory/grid budgets, or more than 32 eligible generators being retained with deadlines;
- simultaneous per-window/global resource overflow retaining partial output, selecting winners by window ID, shedding unrelated accepted lower windows, allocating past a reservation, repeating unbounded diagnostics, or retrying on a timer forever;
- focus, content, cursor, or ledge-neutral restack events reseeding a generator or changing its progress/deadline;
- removed windows remaining in manager state or a pillar ledge list;
- a late timer wakeup with no visual change scheduling a frame;
- a mature no-sway desktop retaining an ornament-owned deadline;
- ornament content being painted inside its owner's outer rectangle;
- ornament geometry being added to input hitboxes or opaque window footprints;
- pointer-only reuse after an ornament-only revision;
- damage rectangles reaching a partial upload, partial `show`, `present_damage`, or direct backend flip;
- a hardware mock being logged as physical success.

Overflow of a generator's documented work/primitive budget must shed or stop only the affected ornament, emit one bounded diagnostic, and leave rio responsive. It must not panic, allocate without bound, or create a permanent retry loop.

## 4. Standard affected commands

Run the commands relevant to the files changed. After final integration, run the complete affected set twice and record both runs.

```sh
cargo test --manifest-path sys/src/lib/r9-desktop-config/Cargo.toml
cargo clippy --manifest-path sys/src/lib/r9-desktop-config/Cargo.toml --all-targets

cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo clippy --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml --all-targets
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo run --manifest-path tools/nixcfg-parity/Cargo.toml

cargo test --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml
cargo clippy --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml --all-targets
cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml

cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test-9p
cargo xtask test-user
cargo xtask std --arch x86-64 --program rio
cargo xtask std --arch aarch64 --program rio
cargo xtask build --arch aarch64 --config orangepi5pro

git diff --check
```

Run the parity executable from the repository root. It takes no `--fixtures` argument: its fixed fixture directory and Nix/Rust catalogs are part of O1.3 ownership. The executable performs real `nix eval` parity and `nix flake check --no-build`; the crate tests include the option-completeness and r9-rebuild artifact audits. Do not substitute snapshots for real `nix eval` parity or add an unregistered fixture.

The ornament QEMU scenarios are wired into the repository's full-gate path as `boot-r9-ornaments-x64` (x86_64, full tier) and `boot-r9-ornaments-a64` (aarch64, full tier):

```sh
nix run .#boot-r9-ornaments-x64
nix run .#boot-r9-ornaments-a64
# Full-gate invocations:
cargo xtask gate --arch x86-64 --full --accel kvm
cargo xtask gate --arch aarch64 --full
```

Raw gate evidence defaults to `target/gates/rio-living-window-ornaments-x64/` and `target/gates/rio-living-window-ornaments-a64/` (boot logs, `captures/boot{1,2}-*.png`, `verify-report.txt/json`). The gates boot the headless virtio-gpu 2D CPU path with four labeled `startupWindows` (acme/serifs, stats/pillars, proof/filigree, moss/moss), capture before-dwell/growing/mature/moved/resized/hidden plus a disabled classic control boot, assert interior CRCs/client interiors unchanged, and run `gates/ornament/ornament_verify.py` fail-closed; host self-test is `python3 -I gates/ornament/selftest.py`. **Q evidence status:** host checks and wiring passed (H); actual QEMU runs are pending in this macOS venue (no Q captures/logs exist; Q class was not claimed). Physical board commands and board identity: pending O6.1.

## 5. Full-frame oracle requirements

Extend the existing `tests/full_frame.rs` pattern rather than comparing only damage rectangles:

1. Drive a live desktop through a lifecycle/growth transition.
2. Render it through the production presenter.
3. Construct a fresh renderer/presenter/surface at the identical retained state.
4. Compare every retained and visible pixel, not only ornament bounds.
5. Assert complete base upload and exactly one complete show/flip for a scheduled CPU frame.
6. Assert idle calls run no Layout/Prepaint/Paint phase and emit no surface operations.
7. Repeat after disjoint updates, pointer movement, occlusion, GUI updates, resize, theme/config activation, hide/close, and backend fallback.

For V3D/Mali mocks, compare the complete `Scene` and presenter calls, then render that scene through the existing r9-gpui full-scene oracle. Canonical rounded source-over ornament pixels must exactly match production CPU oracle pixels for opaque and overlapping translucent quads; structural equality alone is not pixel acceptance.

Physical captures use three separate comparisons: exact same-backend incremental/fresh-oracle equality; exact opaque cross-backend patches; and isolated translucent patches over an opaque control with at most one channel unit of difference only for a documented hardware rounding rule. Stacked translucent physical output is compared with that backend's own fresh oracle. A structurally correct scene or mock pixel in any of these tests remains H evidence only.

## 6. Performance and memory record

Measure after correctness, using a fixed synthetic scenario and a named machine/backend. Record at least:

| Metric | Target protocol | Result |
|---|---|---|
| Ornament tick latency | p50/p95/p99 while four themes grow | H: Darwin 27.0.0 arm64, dev profile, 1024×768 host CPU soft-surface, 1314 samples: p50 5.8 µs, p95 12.2 µs, p99 36.3 µs (log `ornament-stress-metrics.log`) |
| Raster/primitive regeneration | p50/p95/p99 per changed window | H: pooled 871 changed-window samples: p50 6.5 µs, p95 8.5 µs, p99 10.3 µs; peak 715 quads/window (Moss 715, Pillars 30, Serifs 512, Filigree 415) |
| Complete CPU frame | p50/p95/p99 at a named screen size | H: `FullScenePresenter`/`SoftSurface`, 1024×768, 833 frames: p50 860.8 µs, p95 980.1 µs, p99 1055.5 µs |
| Complete V3D/Mali frame | Host mock separately from physical measurement | H mock scene/oracle tests pass (O4); timing not separately benchmarked in stress run; physical pending |
| Primitive counts | Peak per window and total; overflow count | H: four-theme perf scenario peak 1800/window and 2596 total; sustained lifecycle peak 188/window, 290 total; 18-Pillars global overflow: 17 survivors × 960 = 16320, topmost Z shed (1 bounded `QuadLimit`), no partial sets |
| Ornament resource accounting | `resource_stats` windows, allocated-capacity bytes, grid bytes, quads and shed counts must remain within every hard cap, including low-/zero-quad cases | H: asserted every step across stress tests; perf peak windows 4 / bytes 459004 / grid 101712 / quads 2596; lifecycle peak windows 8 / bytes 1265308 / grid 562788 / quads 290; low-quad Filigree grid pressure 5 accepted, 1893360 B grid, max 2100 quads, 1 shed; >32 windows admits exactly 32 lower-Z |
| Retained memory | Manager/generators/quads plus existing frame/atlas memory; ornament totals must pass the hard caps before measurement | H: accounted peak 1265308 B ornament bytes (cap 8388608 B); perf scenario peak frame logical bytes 12582972; no ornament atlas |
| Idle behavior | Ornament deadline count after maturity and no-op frame count | H: mature no-sway deadline=0, post-maturity ornament frames=0, idle probes 10 direct + 183 idle no-op frames; sway=true eligible moss periodic sample 80/80 changed; quiet/no-op ticks 470 in perf scenario |
| Queue behavior | Scheduler pending/in-flight depth and dropped/coalesced requests | H: depth-one confirmed peak pending=1/in-flight=1; perf requested 833/coalesced 0/dropped 0/presented 833; lifecycle requested 93/coalesced 25/dropped 3; late/sway requested 1680/coalesced 1000/dropped 1 |

All figures above are host H (debug/dev profile on the named host), not physical or QEMU measurements and not a universal FPS claim. Raw metrics: `target/gates/rio-living-window-ornaments/ornament-stress-metrics.log`.

No universal FPS or zero-process-wakeups claim is allowed. The commitment is zero **ornament-owned** wakeups at maturity with sway disabled; configuration, managed-seat, GUI, input, and recovery timers continue independently.

## 7. Physical evidence record

Fill one row per actual run:

| Date | Board / SoC | Screen | Backend | Commit | Scenario | Result | Logs/captures |
|---|---|---|---|---|---|---|---|
| Pending | Orange Pi 5 Pro / RK3588S | TBD | CPU `/dev/draw` + VOP2 | TBD | G11 | Not run | TBD |
| Scope-pending | Raspberry Pi 4B / BCM2711 only after explicit owner scope approval | TBD | V3D | TBD | G11 | Out of scope; not run | TBD |
| Pending | Orange Pi 5 Pro / RK3588S | TBD | Mali | TBD | G11 or fail-closed audit | Not run | TBD |

RK3588S has no VideoCore/V3D path. `.planning/PROJECT.md` marks Raspberry Pi hardware out of scope, so the V3D row remains scope-pending and no Pi run is authorized without an explicit owner decision. A Mali row must name the real production display backend. If none exists, record the explicit disabled/fail-closed reason; do not substitute a mock.

## 8. Phase ledger

| Phase | Integration commit(s) | Checks and evidence | Status |
|---|---|---|---|---|---|
| O0 baseline/contracts | `a02e33dd`, `cc408bdb`, `adfcd732`, `30d8ed33` | Baseline/approvals recorded §10; additive v1 amendment drafted + explicitly owner-approved; core contracts/tests in `30d8ed33`; full-scene baseline logs under `target/gates/rio-living-window-ornaments/` | Complete (H); rio integration RED/oracle coverage lands with O3 |
| O1 config/core | `adfcd732`, `6a712b7d`, `1660123f`, `30d8ed33`, `2bff7b00`, `e995afe4` | Config crate tests/clippy pass; old fixtures byte-identical; Nix options/projection + nixcfg schema/fixtures; real `nix eval` parity run green (118 positive / 338 negative / 10 fleet nodes / 16 traps) and `nix flake check --no-build` green; option reference regenerated; core lib 58 pass/1 ignored, ornament_manager 17/17, ornament_raster 9/9 (worker H logs) | Complete (H); integration repeat checks recorded in §11 |
| O2 themes/adapters | `cd835c81`, `5622f0b3`, `1da7529b`, `029d4491`, `25b50c5d`, `ba40b5b4` | Theme tests: moss 12/12, pillars 10/10, serifs 8/8, filigree 9/9; CPU adapter effects 21/21 + ornament_cpu 7/7; V3D helper lib unit tests 7/7 (software oracle opaque/translucent exact pixels, order/clip); clippy no new warnings; all theme quads verified exterior/screen-clipped | Complete (H); integration repeat checks recorded in §11 |
| O3 lifecycle/CPU/reload | `3067ea1e` | Manager ownership/reconcile/snapshot revision/deadline multiplexing/CPU `paint_range` ordering/live activation/full-frame oracle/scheduler tests; integration run with real themes and fresh oracle equality passed 123/123 (1 ignored) across lib/full_frame/frame_phases/ornament_{integration,reload,scheduler,cpu}; log `target/gates/rio-living-window-ornaments/o3-integration.log` | Complete (H); integration repeat checks in §11 |
| O4 hardware scene parity | `b148c940` | V3D/Mali `prepaint` emits ordered screen-clipped quads after shadow before border/body; snapshot ornament revision invalidates `base_scene`/pointer-only reuse; unchanged-revision pointer-only still reuses complete cached base; exact r9-gpui software-oracle pixels equal CPU canonical pixels for opaque and overlapping translucent quads; one `presenter.render` per scheduled frame; production caller audit confirms V3D→Mali→CPU only, generic GPUI/wsys/LegacyPresenter untouched, no path primitive/atlas/hitbox; rio worker lib 69 pass/1 ignored, ornament_gpu 6, full_frame 25, integration 5, reload 9, scheduler 8, cpu 7, p6 1 (H) | Complete (H); integration repeat checks in §11 |
| O5 QEMU/stress/docs | `13cddbca`, `6ec705fb`, `808e6e92`, `a9f4f8b8` | Stress/perf/resource tests 8/8 pass twice; metrics recorded §6; deterministic lower-Z global overflow verified; symmetric QEMU gate files + verifier + flake apps + full-gate wiring added and host-tested (`cargo test -p xtask` green, `gates/ornament/selftest.py` green, `nix-instantiate --parse`, `nix eval --raw .#apps...program` for a64-darwin/a64-linux/x64-linux); docs updated; QEMU Q evidence pending (not run on this macOS venue); final affected checks twice recorded in §11 | In progress (H complete; Q pending) |
| O6 physical acceptance | n/a | No physical hardware run in this macOS venue; Orange Pi 5 Pro CPU/VOP2 and Mali remain pending; production Mali display backend remains unpublished/fail-closed; V3D physical validation is scope-pending because Raspberry Pi hardware is out of project scope per `.planning/PROJECT.md` (no owner scope expansion granted) | Pending/scope-pending (no P claim) |

## 9. Current planning validation (historical planning state; superseded by §10–§11)

- At planning time only documentation changes were present in this package.
- Implementation has since landed on `feat/rio-living-window-ornaments` with the host H evidence recorded in §10–§11; physical/QEMU gates remain pending/scope-pending as recorded there.
- The implementation baseline is the integrated `rio-gpui-full-scene` P0–P6 architecture, whose own physical hardware gates remain pending.
- Existing unrelated modified/untracked files and worktrees are not part of this program and were not cleaned or committed incidentally.

## 10. O0 baseline and owner decisions (2026-12-26)

**Source checkout:** `/Users/neilskinner/code/r9`. At execution start `main` was `c7daaecc` (plan package). While the isolation questions were being answered the owner landed review/audit commits on `main`; the latest is `8d357af0 docs: bound ornament resource usage`. The integration branch was reset to `b4b967e4` and the owner's latest working-tree ornament documentation was copied over only the `docs/rio-living-window-ornaments/` directory (per the HANDOFF bootstrap rule) and committed as planning-only commit `a02e33dd docs: sync ornament plan audit updates`. No unrelated dirty file was copied; `main` implementation remains untouched.

**Worktree inventory before execution:** `main` at `/Users/neilskinner/code/r9`; unrelated execution worktrees at `/Users/neilskinner/code/r9/.claude/worktrees/agent-afcb786216704663e` (dirty `port/src/principal.rs`), `/Users/neilskinner/code/r9/.worktrees/wc6-page-lz4` (dirty `ds/src/lib.rs`, `ds/src/bulk.rs`), and `/Users/neilskinner/code/wt-devgpu-fix` (dirty `port/src/devgpu.rs`). The three-execution-worktree budget was therefore full; no existing worktree was removed, reused, or pruned.

**Owner approvals recorded in conversation (2026-12-26):**
- Worktree-budget exception approved for the isolated integration worktree plus up to two worker worktrees: `/Users/neilskinner/code/r9-wt-rio-ornaments` (`feat/rio-living-window-ornaments`), `/Users/neilskinner/code/r9-wt-rio-ornaments-core` (`feat/rio-ornaments-core`), and `/Users/neilskinner/code/r9-wt-rio-ornaments-rio` (`feat/rio-ornaments-rio`). Existing unrelated worktrees remain untouched; total is temporary six execution worktrees plus `main`.
- Additive `r9-desktop-config` v1 amendment approved as specified in plan §5.3 (seven optional default-omitted keys, validation rows 24a/24b/24c with new error codes, old fixtures byte-identical, legacy rejection, `CONTRACT.md` update).
- No push approval was requested or granted. No Raspberry Pi / out-of-scope V3D physical venue approval was requested or granted; V3D physical work remains scope-pending.

**Production presenter map (as built):** `rio::desktop::serve` selects V3D (`V3dRecovery::open_system`) when physical and not disabled → Mali (`MaliRecovery::open_system`) when V3D is not `Hardware` → CPU `/dev/draw` (`FullScenePresenter` over `DrawTarget`/`DeviceSurface`). `Native::present` enforces the same per-frame order and owns scheduling/frame presentation. CPU uses `FullScenePresenter` with `SceneRenderer::paint_range`; V3D and Mali share `V3dDesktop<P>` and build a complete `r9_gpui::Scene` in Prepaint, with `base_scene` pointer-only reuse and no ornament visual revision in `SceneSnapshot` at baseline. `RioScenePresenter`/`GpuiCompositor`/`LegacyPresenter` remain non-production test/reference paths. `rio` is standalone std Rust with `#![forbid(unsafe_code)]`; host mocks and packet oracles remain H/D evidence only.

**Baseline checks:** `cargo test --manifest-path sys/src/lib/r9-desktop-config/Cargo.toml` at the pre-ornament integration tree passed (all tests, exit 0; log `target/gates/rio-living-window-ornaments/baseline-config.log`). `cargo test --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml` at the same tree passed 431 tests, 0 failed, 1 ignored across all test binaries (exit 0; log `target/gates/rio-living-window-ornaments/baseline-rio.log`). Full-scene P0–P6 host evidence remains recorded in `docs/rio-gpui-full-scene/VERIFICATION.md`, with physical V3D/VOP2/Mali gates pending.

## 11. Final integration evidence and repeated affected checks (2026-12-26)

Final code integration was run at commit `66c7b7db` on `feat/rio-living-window-ornaments` (subsequent change is this documentation-only evidence commit). Raw logs are under `target/gates/rio-living-window-ornaments/` (`final-run1-*.log`, `final-run2-*.log`, `ornament-stress-metrics.log`, `baseline-*.log`).

| Check | Run 1 | Run 2 |
|---|---|---|
| `cargo test --manifest-path sys/src/lib/r9-desktop-config/Cargo.toml` + `cargo clippy ... --all-targets` | PASS (exit 0; pre-existing warnings only) | PASS (exit 0) |
| `cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml` + `cargo clippy ... --all-targets` | PASS (exit 0; pre-existing warning in untouched `tests/hardware.rs`) | PASS (exit 0) |
| `cargo test --manifest-path tools/nixcfg-parity/Cargo.toml` + `cargo run --manifest-path tools/nixcfg-parity/Cargo.toml` | PASS (exit 0); real `nix eval` parity 118 positive / 338 negative / 10 fleet nodes / 16 fleet traps, nix eval 2422 ms, `nix flake check --no-build: green` | PASS (exit 0); same parity counts, nix eval 3062 ms, flake check green |
| `cargo test --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml` + `cargo clippy ... --all-targets` | PASS 571 passed / 0 failed / 1 pre-existing ignored across all test binaries (exit 0); no clippy warnings in changed/new files | PASS 571 passed / 0 failed / 1 ignored (exit 0) |
| `cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml` + `cargo test -p xtask gate::` | PASS 173 passed / 0 failed / 1 ignored (exit 0) | PASS 173 passed / 0 failed / 1 ignored (exit 0) |
| `cargo xtask check` + `cargo xtask clippy` (pre-existing warnings only) | PASS (exit 0) | PASS (exit 0) |
| `cargo xtask test` + `cargo xtask test-9p` + `cargo xtask test-user` | PASS (exit 0) | PASS (exit 0) |
| `cargo xtask std --arch x86-64 --program rio`, `cargo xtask std --arch aarch64 --program rio`, `cargo xtask build --arch aarch64 --config orangepi5pro` | PASS (exit 0) | PASS (exit 0) |
| Gate host checks: `python3 -I gates/ornament/selftest.py`, `py_compile`, `nix-instantiate --parse` (flake + 5 ornament Nix files), `bash -n` witness, `git diff --check` | PASS (exit 0) | PASS (exit 0) |

Notes: the CLI accepts `x86-64` for `cargo xtask std --arch` (not the `x86_64` spelling in the original command-list draft; corrected in §4 above). `gates/nixcfg` / `r9-rebuild` parity fixtures were regenerated and option reference docs updated (`1660123f`); old fixtures were byte-identical. No implementation tests were skipped except the one pre-existing ignored `bench_v3d_pointer_only_scene_cache`; QEMU ornament gates were wired and host-tested but **not executed** in this macOS/aarch64-darwin venue (Q evidence pending), and no physical hardware was available (O6 pending/scope-pending).

**Worker worktree hygiene:** `/Users/neilskinner/code/r9-wt-rio-ornaments-core` and `/Users/neilskinner/code/r9-wt-rio-ornaments-rio` were clean and their commits remained reachable from `feat/rio-ornaments-core` (`a143f3f0`) and `feat/rio-ornaments-rio` (`adaa7e1d`); both worker worktrees were removed with `git worktree remove`, branches retained for owner review. Existing unrelated worktrees and `main` were untouched (`main` advanced independently to `c61e02b7` adding mesh telemetry docs; no ornament work landed on `main`). No push occurred. No new `unsafe` sites were added and no `port/src`/driver files changed.
