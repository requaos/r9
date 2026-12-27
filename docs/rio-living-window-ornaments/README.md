# Rio Living Window Ornaments

**Status:** complete implementation-planning package; implementation not started

This folder contains the executable design, concurrent workstream matrix, isolated-worktree orchestrator prompt, verification ledger, and preserved procedural prototype for opt-in living rio window frames.

## Package map

| Document | Purpose |
|---|---|
| [rio-living-window-ornaments-plan.md](rio-living-window-ornaments-plan.md) | Authoritative architecture, configuration, lifecycle, rendering, themes, phases, and acceptance criteria |
| [EXECUTION.md](EXECUTION.md) | Dependency DAG, task IDs, exclusive file ownership, concurrent subagent assignments, integration protocol, and stop conditions |
| [HANDOFF.md](HANDOFF.md) | Self-contained prompt for an orchestrator executing in an isolated integration worktree |
| [VERIFICATION.md](VERIFICATION.md) | Host/device/QEMU/physical evidence matrix, commands, performance record, and phase ledger |
| [ornament-reference.md](ornament-reference.md) | Original four-theme procedural prototype, preserved as subordinate design reference |

## Target architecture

- Native production target: `sys/src/libstd_r9/examples/rio/`.
- Retained `WindowedDesktop` ornament manager with deterministic, elapsed-time generators for moss, pillars, serifs, and filigree.
- Current-window reconciliation for mouse, native `wctl`, labels, visibility, workspaces, stacking, close, and reload.
- Strictly exterior, screen-clipped, backend-neutral ordered quads shared by CPU, V3D, and Mali; no nonexistent GPUI path primitive.
- Per-window insertion after optional shadow and before border/body, with no ornament input hitboxes.
- Existing Layout → Prepaint → Paint presenters and V3D → Mali → CPU selection; no private rendering or presentation path.
- Damage only for scheduling/diagnostics. Every scheduled frame is complete and flips once; idle frames do nothing.
- Zero ornament-owned deadlines at static maturity with sway disabled, without claiming zero unrelated process wakeups.
- Pre-allocation per-theme, per-window, aggregate-grid, aggregate-memory, generator-count, and diagnostics budgets with deterministic back-to-front admission.
- Default-disabled additive `services.desktop.ornaments` configuration through Nix, `r9-nixcfg`, `r9-desktop-config`, `svc/desktop.cfg`, and live activation.

## Execution and evidence

Use one isolated integration worktree plus at most two worker worktrees, leaving `main` untouched and respecting existing global worktree ownership. Four theme agents and separate CPU/GPU adapter agents can work concurrently under the ownership rules in `EXECUTION.md`.

The implementation follows the integrated [`rio-gpui-full-scene`](../rio-gpui-full-scene/README.md) contract. Host mocks, device/packet oracles, symmetric QEMU, and authorized physical evidence remain separate gates. Physical completion cannot be inferred from host tests, Mali remains fail-closed without a real production display backend, and V3D physical work is scope-pending because Raspberry Pi hardware is out of project scope without an explicit owner decision.

To execute, give the orchestrator [HANDOFF.md](HANDOFF.md). No implementation, push, frozen-config amendment, or unrelated worktree cleanup is authorized implicitly by this planning package.
