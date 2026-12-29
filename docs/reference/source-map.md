# Documentation source map

> **Status:** Consolidation register for the historical corpus.
> **Rule:** Original plans and evidence remain intact until extraction and review are complete.

This map identifies where durable material from the old documentation belongs. It is not a license to treat every source as current. Active work in other worktrees is outside this baseline.

Current topic pages describe the final canonical implementation directly. Planning records are linked by descriptive topic after the explanation, not used as a substitute for current specification or evidence. The frozen [canonical mesh and RBAC contract](../../.planning/CANONICAL-MESH-RBAC-CONTRACT.md) supersedes versioned wire tags in older identity design records; the [cutover execution record](../../.planning/CANONICAL-MESH-RBAC-EXECUTION.md) records commands and venue boundaries for that work.

## Root and current operator documents

| Source | Canonical destination or disposition |
|---|---|
| `README.md` | Concise project quick start; expanded into `docs/README.md`, architecture, Nix, storage, and self-hosting pages. Its broad self-hosting wording is stale relative to current requirements. |
| `HowItWorks.md` | Living implementation tour; split by topic into architecture, protocol, desktop, storage, and telemetry pages. Keep its code-change update discipline. |
| `UNSAFE-AUDIT.md` | Code-adjacent safety ledger; summarized and linked from `architecture/security.md`. |
| `docs/releases.md` | Release operations under `development/nix.md` and `development/testing-and-ci.md`. |
| `docs/r9-x64-gate-venues.md` | `development/testing-and-ci.md`. |
| `docs/r9-nix-options-reference.md` | Generated reference linked from `configuration/nixcfg.md`; regenerate rather than hand-edit. |
| `docs/threat-model.md` | `architecture/security.md`, protocol, and identity pages; dated implementation snapshots remain historical. |

## Architecture, protocols, and storage

| Source family | Destination |
|---|---|
| `plan_r9_architecture_code_compendium_v3_0.md`, `r9_implementation_guide_for_agentic_developers_v3_0.md`, `.planning/r9-architecture-and-code-v4.md`, amended guides | Architecture and decision pages; historical rationale and superseded sections remain in timeline events. |
| `.planning/rfc-9p2000-aead.md`, `9p2000-aead-improvements-*`, `factotum-mesh-bringup.md`, `.planning/aead-execution-dashboard.md` | `protocols/9p2000-aead.md`; execution history in AEAD events. |
| `two-tier-swap-subsystem-plan.md`, `shared-segment-plan.md`, and dated kernel memory and swap planning records | `architecture/kernel-and-memory.md` and timeline events. |
| `ds/IDSET64.md`, dated identity-set design records, identity-scaling documents | `architecture/data-structures.md` and `mesh/identity-and-credential-formats.md`. |
| `storage-root/`, dated storage-engine planning records, `r9pkgs/wave-2-venti-pkgstore-rebuild.md` | `storage/fossil-and-venti.md`, `storage/paqfs-and-boot.md`, and package/rebuild pages. |
| `devip-contract.md`, `netmgr-and-startup-layout-contract.md`, `r9-network-audio.md` | `architecture/networking.md` and desktop/services material. |
| `composable-hardware-drivers-plan.md`, `bare-metal-targets-orangepi5-rv2.md`, `orangepi*/` | `architecture/hardware.md`; active physical bring-up remains separate and unmerged. |

## Mesh, identity, and authorization

| Source family | Destination |
|---|---|
| `domctl_domain_authority_cli_libstd_r9.md`, `domctl-qr-invite-design.md`, `enrollsrv-claim-responder-design.md` | `mesh/domains-and-domctl.md`, `mesh/discovery-and-enrollment.md`; older versioned enrollment tags are superseded by the frozen canonical contract. |
| `meshcerts_roaringbitmap_crl_integration.md`, `cert-verify-chain-design.md`, `certified-sessions.md`, `IDENTITY-WIRE.md`, `IDENTITY-SCALING.md` | `mesh/identity-and-credential-formats.md`, `architecture/security.md`; identity semantics carry forward under canonical unversioned names and layouts. |
| `r9-mesh-service-discovery.md`, `factotum-mesh-bringup.md` | `mesh/discovery-and-enrollment.md` and protocol page; `r9-mesh-service-discovery.md` remains the active discovery specification where it matches the canonical beacon contract. |
| `r9-rbac-stacked-acl-spec.md`, `r9-domctl-rbac-design.md`, `mesh-telemetry/decisions/policy.md` | `mesh/rbac-and-quotas.md`; one unified full-width policy replaces narrow-mask and separate quota designs. |
| `r9-roads-federated-identity-spec.md`, `r9-roadssrv-daemon-design.md` | `mesh/roads.md`. |
| `cpusrv-r9cpu-daemon-design.md`, `r9term-handshake-r9cpu-design.md` | `mesh/cpu-service.md` and `desktop/applications-and-terminal.md`. |
| `mesh-telemetry/` | `mesh/telemetry-and-meshviz.md`, RBAC/quota, data structures, and timeline events. |

## Migration and experiments

| Source family | Destination |
|---|---|
| `r9-adr-008-aligned-migration-plan.md`, `r9-m1-*` through `r9-m8-*`, `proc-migration/` | `architecture/live-process-migration.md` and migration timeline events. |
| `r9-virtual-machines-and-linux-subsystem.md`, `r9-distributed-llm-plan.md`, `orangepi5pro-native-llm/` | `architecture/virtualization-and-inference.md`. |
| `minimega-experiments/` | `experiments/minimega/`; canonical scenario IDs and proposed flows only in this baseline. Active `feat/minimega-*` work is not edited or claimed. |
| `r9-mesh-permissions-and-test-plan.md`, `.planning/r9-permissions-and-test-plan.md`, `tools/perm-suites/` | Scenario oracles and security/permission documentation; subordinate to the unified experiment catalog. |

## Declarative systems and self-hosting

| Source family | Destination |
|---|---|
| `r9-nixcfg-crate-design.md`, `r9-nix-host-module-parity-plan.md`, `nixcfg-coverage/` | `configuration/nixcfg.md`. |
| `r9-nixcfg-rebuild-plan.md`, `r9-rebuild-cmd-design.md`, `launch-base/` | `configuration/r9-rebuild.md` and `development/nix.md`. |
| `r9pkgs/`, `r9-inst-cmd-design.md`, `installer/` | `configuration/packages-and-installation.md`. |
| `selfhost-prep-roadmap.md`, `harvey-supply.md`, `upstream_backport_plan.md`, `tools/r9-toolchain/`, `sys/bootstrap/` | `development/self-hosting.md` and timeline events. Current self-hosting requirements supersede older preparation-only status. |

## Desktop and shell

| Source family | Destination |
|---|---|
| `r9-declarative-desktop-plan.md`, `r9-desktop-convergence-plan.md`, `r9-desktop-customization.md`, `rio-appearance-config/` | `desktop/rio-appearance.md` and nixcfg/rebuild examples. |
| `rio-gpui-full-scene/`, `rio-living-window-ornaments/`, `r9-gpui-*`, `r9-draw-and-frame.md` | `desktop/rio-appearance.md` and `desktop/applications-and-terminal.md`; pre-existing active edits are not overwritten. |
| `r9term-*` | `desktop/applications-and-terminal.md` and release/CPU-service pages. |
| `r9-modern-rc-and-starship-plan.md`, dated modern-rc research and implementation records | `userland/rc.md`; donor grammar is the base language, modern features are extensions. |

## Planning corpus disposition

| `.planning/` area | Disposition |
|---|---|
| `PROJECT.md`, `ROADMAP.md`, `REQUIREMENTS.md` | Historical context and requirement status, reconciled against current code. Do not repeat stale Harvey/self-hosting claims. |
| `STATE.md`, `HANDOFF.md`, `RETROSPECTIVE.md` | Append-only execution history and handoff context; timeline sources, not current dashboards. |
| `MILESTONES.md`, `milestones/` | Milestone chronology, plan/summary/verification sources for event pages. |
| `phases/` | Driving plans, decisions, execution summaries, reviews, and evidence for current topic pages and event pages. |
| `legacy/` | Frozen Harvey-rooted history. Use for early timeline events, never as live state. |
| `milestones/superseded/` | Superseded design history only; never implementation evidence. |
| `desktop-milestone/` | Parallel desktop, identity, installer, and migration design/evidence sources. |
| `media-mobility/` | Retained proposed, unscheduled planning state: [`OUTLINE.md`](../../.planning/media-mobility/OUTLINE.md) is the current program proposal, [`DEPENDENCIES.md`](../../.planning/media-mobility/DEPENDENCIES.md) is its dependency and ownership register, and `OUTLINE-V1-SEMANTIC-WORKER.md` is superseded background. Current topic pages and execution event pages require later implementation and evidence. |
| `debug/`, `WINDOWS.md`, `SCALE-AUDIT.md` | Defect chronology, known limitations, and verification boundaries. |
| `codebase/`, `intel/` | Secondary architecture/context indexes; verify against current code. |
| `INGEST-CONFLICTS.md`, `ingest-manifest.yaml` | Historical precedence and conflict-resolution record; later dated decisions still win. |
| `CANONICAL-MESH-RBAC-PLAN.md`, `CANONICAL-MESH-RBAC-CONTRACT.md`, `CANONICAL-MESH-RBAC-EXECUTION.md` | Supporting rationale, frozen canonical names/bytes/limits, and append-only commands and evidence for the pre-beta mesh/RBAC cutover; current pages explain the resulting system directly. |

## Unmapped-artifact rule

Before old entry points are replaced by compatibility pointers, every file in the corpus must receive one of these dispositions: extracted into a topic page, synthesized into an event, retained as active planning state, retained as raw evidence, generated documentation, or obsolete with a reason. No historical evidence should be deleted merely to make the tree look tidy.
