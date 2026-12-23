# Linux agent handoff prompt

Give the Linux agent a checkout containing this directory and provide the following prompt by reference. The implementation contract is [`PLAN.md`](PLAN.md).

---

Read `docs/rio-appearance-config/PLAN.md` and implement the rio appearance configuration work end to end on this Linux host. Treat that plan as the source of intent and acceptance criteria. Also read `docs/r9-desktop-customization.md`, `sys/src/lib/r9-desktop-config/CONTRACT.md`, and the current rio/Nix implementation before editing.

Start by inspecting the repository status and current revisions. Work in an appropriately named feature branch or worktree, preserve unrelated user changes, and re-ground every path, command, option, and test named in the plan against the checkout. If the tree has drifted from the plan, record the drift and follow the current architecture without weakening the requested behavior or compatibility requirements. Do not silently narrow the scope.

Implement in the plan's order:

1. Shared `r9-desktop-config` settings, validation, resolution, optional v1 wire keys, and classic-compatible encoding.
2. Identical host-Nix and Rust `r9-nixcfg` options/defaults/errors/projection, with positive and negative parity fixtures on both architectures.
3. Shared rio geometry and software rendering, including painting, hit testing, occlusion, damage, and live style updates.
4. wsys and V3D/GPUI rendering with the same semantics.
5. The two tested example modules and all operator/reference/contract documentation.
6. Live Linux desktop evidence for classic -> modern flat -> modern 3D pills -> classic, including switch/rollback without restarting rio.

The non-negotiable invariants are:

- Classic Plan 9 remains the default and is pixel-for-pixel unchanged.
- Existing border and color option names remain stable.
- New wire keys are optional and default-valued new keys are omitted so classic `desktop.cfg` remains byte-identical.
- Both evaluators have exact option, normalized JSON, and first-error parity.
- Rounded visuals and rounded hit testing cannot diverge; menu gaps and transparent window corners must not activate hidden targets.
- All rio render paths receive the feature, not only the software painter.
- Existing scroll, wsys publication, mouse, focus, and window-management behavior remains unchanged.
- Do not add a parallel configuration system, rename existing options, or make modern styling a new default/preset.
- Do not weaken tests or assertions to obtain a pass. Establish a control for any apparently pre-existing failure.

Use small, reviewable commits as phases reach green. Run the affected tests and clippy, full `tools/nixcfg-parity`, relevant repository checks, supported-architecture rio builds, and the live desktop gate twice consecutively as required by the plan. Keep generated evidence in the repository's normal untracked evidence location. Record exact commands, revisions, results, and any limitations in `docs/rio-appearance-config/EXECUTION.md`; distinguish host-test evidence from actual visual/input evidence.

Do not add Claude/AI attribution or generated-by trailers to any commit. Do not push, merge to `main`, or alter unrelated milestone/tracker state without the owner's explicit approval.

When finished, report:

- Commits and files changed.
- Final option/wire contract and any grounded deviations from the plan.
- Test, parity, clippy, cross-build, and live-gate results with evidence locations.
- Classic pixel/wire compatibility results.
- Live switch/rollback observations.
- Any remaining limitation or follow-up, stated explicitly rather than implied away.

If blocked, stop at a clean checkpoint, record the blocker and the exact reproduction in `EXECUTION.md`, and ask for a decision rather than substituting a smaller feature.
