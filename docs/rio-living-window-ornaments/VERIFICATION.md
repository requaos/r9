# Rio Living Window Ornaments — Verification and Evidence Ledger

**Current status:** planning complete enough for orchestration review; implementation not started
**Code status:** no ornament implementation exists; the original prototype is documentation-only
**Physical status:** no ornament-specific QEMU or physical V3D/VOP2/Mali evidence exists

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
| **G0 baseline** | Existing rio, desktop-config, nixcfg, and full-scene checks; production presenter map; worktree inventory | H + recorded baseline | Not started |
| **G1 configuration** | Disabled defaults; every enum; dwell/tick boundaries; invalid values; unknown/duplicate keys; old fixture byte stability; v1 round trips; canonical JSON; Nix/r9-nixcfg parity; legacy rejection of customization | H, plus real `nix eval` parity where supported | Not started |
| **G2 lifecycle** | Add/remove; empty desktop; dwell boundary; move/resize by mouse and native `wctl`; sweep start/end; hide/unhide; close; workspace/sticky changes; label-driven theme; config reload; stale-node removal | H | Not started |
| **G3 generators** | All growth stages and maturity for moss, pillars, serifs, filigree; deterministic seed; cached output equals a freshly replayed generator at the same logical timestamp; finite coordinates/widths; primitive caps; no own-outer-rectangle intrusion; screen clipping | H | Not started |
| **G4 pillar dependencies** | Screen-bottom and window ledges; only visible stationary lower windows; lower-window move/hide/close/workspace change revalidates upper pillars | H | Not started |
| **G5 scheduling** | No frame before dwell; changed tick requests one frame; unchanged timeout requests none; late tick is bounded; mature/disabled/hidden states add no ornament deadline; `vineSway=true` is explicitly periodic | H | Not started |
| **G6 CPU full scene** | Production `FullScenePresenter`; after-shadow/before-border/body order; overlap/occlusion; GUI holes; menu/sweep; pointer-only frames; removed art; empty scene; alternating disjoint updates; fresh-oracle pixel equality | H + D where existing redraw oracles apply | Not started |
| **G7 hardware scene construction** | V3D/Mali `Scene` contains the same ordered clipped quads; ornament revision defeats stale pointer-only base reuse; exactly one `presenter.render`; no new path primitive, atlas ownership, or presentation route | H mocks | Not started |
| **G8 input and client compatibility** | No ornament hitboxes; hit tests unchanged at exterior points; `/dev/wsys` geometry and client coordinates unchanged; console/GUI interiors unchanged except legitimately occluded by a higher window's exterior art | H + D/Q | Not started |
| **G9 sustained load** | Four themes, overlapping windows, text and GUI updates, sweep/resize, config churn, atlas eviction, reset/fallback/recovery; bounded primitives/memory; p50/p95/p99 frame/tick/raster timings | H; Q where practical | Not started |
| **G10 symmetric QEMU** | Four labeled stationary windows; before-dwell/growing/mature/after-move captures; disabled control; interior CRC; full-frame oracle; x86_64 and aarch64 | Q | Not started |
| **G11 physical display** | CPU full upload + VOP2 complete flip; V3D order/clips/release/vsync; sustained input; no stale art/tearing/double presentation; Mali real backend or explicit fail-closed result | P | Pending venue |
| **G12 hygiene** | Affected tests twice after final integration; cross-builds; docs match behavior; no unsafe additions; worker worktrees clean/reachable and removed; logs bounded | H/P as applicable | Not started |

## 3. Required negative tests

At minimum, prove rejection or safe shedding for:

- zero, negative, overflowing, or otherwise out-of-range growth timing values at the configuration layer;
- unknown theme/ledge/fade strings and duplicate/unknown wire keys;
- non-finite path coordinates/widths, degenerate rectangles, inverted/off-screen rectangles, and excessive point/primitive counts;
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
cargo xtask nixcfg-parity --fixtures gates/nixcfg/fixtures/

cargo test --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml
cargo clippy --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml --all-targets
cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml

cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test-9p
cargo xtask test-user
cargo xtask std --arch x86_64 --program rio
cargo xtask std --arch aarch64 --program rio
cargo xtask build --arch aarch64 --config orangepi5pro

git diff --check
```

Also run the real Nix evaluation/parity checks used by the existing desktop configuration gates, including `nix flake check --no-build` when available. Do not substitute snapshots for real `nix eval` parity.

The ornament QEMU scenario must be wired into the repository's full-gate path; record its final exact command here rather than inventing an unsupported standalone invocation:

```text
QEMU gate command: pending O5.1 implementation
Physical board commands and board identity: pending O6.1
```

## 5. Full-frame oracle requirements

Extend the existing `tests/full_frame.rs` pattern rather than comparing only damage rectangles:

1. Drive a live desktop through a lifecycle/growth transition.
2. Render it through the production presenter.
3. Construct a fresh renderer/presenter/surface at the identical retained state.
4. Compare every retained and visible pixel, not only ornament bounds.
5. Assert complete base upload and exactly one complete show/flip for a scheduled CPU frame.
6. Assert idle calls run no Layout/Prepaint/Paint phase and emit no surface operations.
7. Repeat after disjoint updates, pointer movement, occlusion, GUI updates, resize, theme/config activation, hide/close, and backend fallback.

For V3D/Mali mocks, compare the complete `Scene` and presenter calls as well as available backend oracle pixels. A structurally correct scene in a mock is H evidence only.

## 6. Performance and memory record

Measure after correctness, using a fixed synthetic scenario and a named machine/backend. Record at least:

| Metric | Target protocol | Result |
|---|---|---|
| Ornament tick latency | p50/p95/p99 while four themes grow | Pending |
| Raster/primitive regeneration | p50/p95/p99 per changed window | Pending |
| Complete CPU frame | p50/p95/p99 at a named screen size | Pending |
| Complete V3D/Mali frame | Host mock separately from physical measurement | Pending |
| Primitive counts | Peak per window and total; overflow count | Pending |
| Retained memory | Manager/generators/quads plus existing frame/atlas memory | Pending |
| Idle behavior | Ornament deadline count after maturity and no-op frame count | Pending |
| Queue behavior | Scheduler pending/in-flight depth and dropped/coalesced requests | Pending |

No universal FPS or zero-process-wakeups claim is allowed. The commitment is zero **ornament-owned** wakeups at maturity with sway disabled; configuration, managed-seat, GUI, input, and recovery timers continue independently.

## 7. Physical evidence record

Fill one row per actual run:

| Date | Board / SoC | Screen | Backend | Commit | Scenario | Result | Logs/captures |
|---|---|---|---|---|---|---|---|
| Pending | Orange Pi 5 Pro / RK3588S | TBD | CPU `/dev/draw` + VOP2 | TBD | G11 | Not run | TBD |
| Pending | Orange Pi 5 Pro / RK3588S | TBD | V3D | TBD | G11 | Not run | TBD |
| Pending | Orange Pi 5 Pro / RK3588S | TBD | Mali | TBD | G11 or fail-closed audit | Not run | TBD |

A Mali row must name the real production display backend. If none exists, record the explicit disabled/fail-closed reason; do not substitute a mock.

## 8. Phase ledger

| Phase | Integration commit(s) | Checks and evidence | Status |
|---|---|---|---|
| O0 baseline/contracts | TBD | TBD | Not started |
| O1 config/core | TBD | TBD | Not started |
| O2 themes/adapters | TBD | TBD | Not started |
| O3 lifecycle/CPU/reload | TBD | TBD | Not started |
| O4 hardware scene parity | TBD | TBD | Not started |
| O5 QEMU/stress/docs | TBD | TBD | Not started |
| O6 physical acceptance | TBD | TBD | Pending venue |

## 9. Current planning validation

- Documentation-only changes have been made for this package.
- No ornament source, test, Nix option, wire key, QEMU gate, or hardware implementation has been executed.
- The implementation baseline is the integrated `rio-gpui-full-scene` P0–P6 architecture, whose own physical hardware gates remain pending.
- Existing unrelated modified/untracked files and worktrees are not part of this program and must not be cleaned or committed incidentally.
