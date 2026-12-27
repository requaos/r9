# M0.1 Baseline — 2026-12-26

Integration venue: `/Users/neilskinner/code/r9-wt-mesh-telemetry`, branch
`feat/mesh-telemetry-rbac`, created from `main` at
`2f360444524d1f2a92f222cd9765b346f7034a82` (`merge: rio living window ornaments`).

## Worktree and dirty-state inventory

Before creating the integration checkout `git worktree list --porcelain` showed
only the source checkout `/Users/neilskinner/code/r9` (`main`). That checkout has
unrelated dirty work which is left untouched and is not carried into this
branch:

- modified `docs/rio-gpui-full-scene/README.md` and `VERIFICATION.md`;
- untracked `.planning/config.json`, `.planning/state.json`, `.planning/debug/`,
  `.planning/desktop-milestone/`, `.planning/ui-reviews/`, and
  `docs/.DS_Store`.

The integration worktree is the only execution worktree currently created. Two
worker worktrees (`r9-wt-mesh-kernel`, `r9-wt-meshviz`) remain within the
three-execution-worktree budget and will only be created after M0 contracts
land. No existing worktree, branch, Nix store, or unrelated target is touched.

## Current implementation maps

| Area | Observed baseline |
|---|---|
| `ds` | `ds/src/lib.rs` registers `slab`, `roaring`, `setops`, `clientset`, `waitqueue`, `lz4`, `bulk`, `aead_pager`; no `rate_ring` or `gcra`. `ds` is `no_std` (host test), and individual modules carry `#![forbid(unsafe_code)]`. |
| RBAC | `sys/src/lib/r9-rbac/src/lib.rs` implements signed `R9RBAC01` v1 (magic at `0..8`, version 1 at `8..10`, 160-byte header, Ed25519 over `0..96`, BLAKE3 body over `160..`). Sections are fixed-order Provider, ClaimMap, Scope, ScopeRoleMatrix, Principal, then the IndexArena (documented as Section 5). `HandlePermit.validated_policy_seq` is `u32` and truncates `policy_seq as u32`. There is no quota profile or quantitative evaluator. |
| Open format | `port/src/ras.rs::O_BINARY` (`1 << 30`) and `OpenFormat::{Ascii,Binary{version}}` are the existing open-format mechanism; `exportfs` latches it at `Topen`/`Tcreate` and `devmnt`/`aead_loop` already parse `EXT_OBINARY`. `Tcompound` exists in `chan/msg.rs`, `exportfs.rs`, `devmnt.rs`, and `aead_loop.rs`, but compound open steps currently inherit ASCII format. |
| Transport | `EXT_DEADLINE`, `EXT_STREAM_PRIO`, `EXT_OBINARY`, `SOFT_MOUNT`, `Tflush`, `StreamEngine`, and relay deadline deduction already exist in `port/src/chan/{tlv.rs,transport.rs}`, `exportfs.rs`, `devmnt.rs`, and `aead_loop.rs`. `StreamEngine` currently clamps credits to `MSIZE` page windows and production clocks still have zero-time seams. |
| Mesh device | Real device is `port/src/mesh.rs` (`DEV_MESH`). Existing QIDs: `MESH_DIR=0`, `MESH_CTL=1`, `MESH_STATUS=2`, `MESH_HEALTH=3`, `MESH_RING=4`, and connection namespace `(1 << 40) | conv_id` (`MESH_CONN_DIR`, mask `0xffff_ffff`). There is no `/net/mesh/stats` aggregate, per-conversation stats, R9MS codec, RBAC filter, or quota state. |
| User programs | Native programs are standalone crates under `sys/src/libstd_r9/examples/` (`r9-9p`, `meshsession`, `domctl`, `discover`, `r9-infer`, ...). No `meshviz` crate exists. Common examples are independent Cargo workspaces registered in `xtask`/`flake.nix`. |
| GPUI | `sys/src/lib/r9-gpui` provides `R9Window::draw_frame`, `Prepaint`, `FramePipeline`, `Scene` with `Quad`/`MonochromeSprite`/`PolychromeSprite`/`Underline`, `GlyphAtlas`/`SharedGlyphAtlas`, and `TextPainter::with_shared_atlas`. `R9Window` currently has no public shared-atlas accessor; the presenter is private. |
| Gates/packaging | Port test targets are explicit in `xtask/src/test9p.rs::PORT_TESTS`; user cores/shells are explicit in `xtask/src/testuser.rs`; native builds use `xtask/src/std_build.rs`; full QEMU apps are explicit in `xtask/src/gate.rs` and `flake.nix`. `gates/nixcfg/parity-fixtures.nix` and `tools/nixcfg-parity` are the two registered parity catalogs. |

## Baseline test snapshot

- `cargo test -p ds --lib` at the base commit: 147 passed, 3 ignored.
- No mesh-telemetry, RBAC quota, R9MS, GCRA, ring, collector, meshviz, or
  physical evidence exists at the baseline.
- Existing `docs/rio-gpui-full-scene` host evidence is a prerequisite baseline
  only and is not meshviz evidence.

## M0 contract decisions

- Policy / RBAC format and full-u64 fencing: `decisions/policy.md`
- Wire ABI, identity, Q8, drop windows, pagination, coherent feedback record:
  `decisions/telemetry.md`
- Ring ABA/fence, coherent feedback publication, GCRA/reservation/rebase,
  deferred pacing/flush/credit, collector transport cancellation:
  `decisions/concurrency.md`
- Meshviz crate/rendering ABI, coverage sprites, scene oracle, authenticated
  inference bridge: `decisions/meshviz.md`
- Golden vectors: `docs/mesh-telemetry/fixtures/`
