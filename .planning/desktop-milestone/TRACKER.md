# Declarative desktop milestone — tracker

Branch: `feat/declarative-desktop` (from `9fe5bde4`). Design: `docs/r9-declarative-desktop-plan.md`.
Contract: `sys/src/lib/r9-desktop-config/CONTRACT.md` (frozen v1 types, commit below).
Orchestrator owns: Cargo manifests/lockfiles, `rio/src/{desktop,main,lib}.rs` routing until E1 assigned, this file.

## Owner holds
| Hold | Status |
|---|---|
| B1 kernel input (`#i/mousex`, wheel) | proposal pending (R7) — NOT approved |
| B2 kernel named-image presentation | proposal pending (R8) — NOT approved |

## Work packages
| WP | Owner/agent | Files | Deps | Status | Ref |
|---|---|---|---|---|---|
| contract freeze | orchestrator | lib/r9-desktop-config skeleton | — | done | (this commit) |
| A1 contract impl | agent | lib/r9-desktop-config/ | freeze | running | |
| R1–R9 discovery | Explore agents | read-only | — | running | |

## Gate evidence
(PASS / FAIL / PRE-EXISTING / BLOCKED-ENV / BLOCKED-OWNER / NOT RUN)
