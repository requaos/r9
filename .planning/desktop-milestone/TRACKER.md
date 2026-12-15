# Declarative desktop milestone — tracker

Branch: `feat/declarative-desktop` (from `9fe5bde4`). Design: `docs/r9-declarative-desktop-plan.md`.
Contract: `sys/src/lib/r9-desktop-config/CONTRACT.md` (frozen v1 types `9e25f7f3`).
Orchestrator owns: Cargo manifests/lockfiles, `rio/src/{desktop,main,lib}.rs` until E1 assigned, this file.
Baseline: `BASELINE.md` (603c25e1). Pre-existing failures: guitools `tests/wire.rs::a_vt_frame_reaches_the_draw_transport`; inst 2 argv tests fail only with long macOS $TMPDIR (pass with TMPDIR=/tmp). rio has 11 pre-existing clippy warnings.

## Owner holds
| Hold | Status | Doc |
|---|---|---|
| B1 kernel input (`#i/mousex`, wheel) | interface APPROVED 2026-12-15 with recs (tick pump yes, legacy msec counter, EV_BITS probe yes); diff review still required before integration | B1-PROPOSAL.md |
| B2 kernel named-image presentation | interface APPROVED 2026-12-15 with recs (cut links on unpublish for all, poll, GPU-bound Z-order out of scope); diff review still required | B2-PROPOSAL.md |

## Work packages
| WP | Files | Deps | Status | Ref |
|---|---|---|---|---|
| contract freeze | lib/r9-desktop-config skeleton | — | done | 9e25f7f3 |
| A8 doc correction | docs plan | — | done | fbe8a8c5 |
| A1 contract impl | lib/r9-desktop-config/ | freeze | running (worktree) | |
| A2+A3 schema/merge/emit/wizard | r9-nixcfg src, inst wizard | A1 | queued | |
| A4+A5 host Nix + parity | nix module, gates/nixcfg, tools/nixcfg-parity | contract order | running (worktree) | |
| A6 generation | r9-rebuild generation.rs + tests | A1, A2 | queued | |
| A7 activation | r9-rebuild lib.rs, supervisor.rs + tests | A6 iface (unit hash) | queued | |
| B0 input transport | r9-draw input.rs | — | running | |
| C2 wallpaper | rio wallpaper.rs, guitools codec | — | running | |
| C3 effects | rio effects.rs | — | running | |
| D1 font loader | r9-draw font*.rs | — | running | |
| D3 remapper | rio pointer.rs | — | running | |
| D4 mouse FIFO | rio windev.rs, mousequeue.rs | — | running | |
| C1 theme/geometry, C5 loader, D2, D5, D6, E1, E2, C4, E3 | | various | queued | |

## Discovery facts to honour
- test-user runs r9-rebuild `--lib` only → put key regression tests in src/ cfg(test) as well.
- `switch` promotes without --apply (kept); --apply uses fresh supervisor state → must exclude rio / session_pending.
- Rust evaluator accepts unknown keys → add recursive check for new groups. No registry key/count equality check exists → A5 adds.
- Pre-existing input bugs (R5): wheel double delivery (desktop.rs:622/902), native Window.mouse unbounded growth (window.rs:405), GPUI sticky modifiers from runes (keymap.rs:101, event.rs:319), no capture, wsys short-read duplication (window.rs:215).

## Gate evidence
See BASELINE.md for pre-milestone. Milestone results: (pending)
