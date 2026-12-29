# Complete Nix Module Options Audit, Modular Split & `r9-rebuild` Realization Plan

> **Media-mobility alignment (2026-12-29):** NixOS guest configuration is a separate upstream-Nix/`nixosSystem` artifact, not another r9 host-schema domain or an expansion of the Rust evaluator. Media launch/store emission integrates through `.planning/media-mobility/DEPENDENCIES.md`; current canonical RBAC/schema edits have priority and must land before any media changes to shared schema, realizer, `flake.nix`, or gate files.

* **Scope:**
  1. **Modularize** monolithic `nix/modules/r9-node-options.nix` and `sys/src/lib/r9-nixcfg/src/schema.rs` into clean, mirrored per-domain submodules (enabling conflict-free parallel development and maintainable long-term growth).
  2. **Expand** Nix options so **every landed `r9` feature, daemon, and `r9pkgs` application** is named, typed, validated, auto-wired, and parity-tested (`boot.root.*`, `STOR-10`/`STOR-13` disk-index options, `security.{factotum,rbac}`, `services.{roads,enrollsrv,crlsync,webfs,upas}`, `services.cpu.migration.*`, `services.desktop.{bar,plumber,fbcons}`, `services.audio.mux`, `programs.{git,toolchain}`, `users.users.<name>`, `time.*`, `environment.{variables,namespace}`, `networking.*`, `boot.debug.*`).
  3. **Close all drift:** project every previously-dropped declared option into `normalizedSpec` (`tools/nixcfg-parity/`) and update `r9-rebuild/src/generation.rs` to launch the real Rust daemons (`ventisrv`, `fossilsrv`, `migd --serve --live`, `plumber`, `bar`, `webfs`, `crlsync`, `roadssrv`, `enrollsrv`, `audiomux`, `upas`, `r9-cc`, `r9sl`).
  4. **Generate** a schema-verified `docs/r9-nix-options-reference.md` and pass `2x GREEN` across `nixcfg-parity`, host tests, and live `r9-rebuild switch`/`rollback`.
* **Isolation Guarantee:** **Zero kernel (`port/`, `aarch64/src/`, `x86_64/src/`) or GPU/Venus (`r9-venus`, `r9-gpui`, `rio`, `gates/gpu/`) files are touched.**

---

## 1. Parallelized Wave & Subagent Execution Map

```text
Wave N0 (Serial — Zero-Behavior-Change Modular Split)
  └─ [N0] wave-0-module-split.md
          (split nix/modules/r9-node-options.nix -> nix/modules/r9/*.nix
           and r9-nixcfg/src/schema.rs -> r9-nixcfg/src/schema/*.rs; prove 100% parity)
        │
        ├────────────────────────────┬────────────────────────────┐
        ▼                            ▼                            ▼
Wave N1 (3× Parallel — ZERO Overlapping Files Across Domain Submodules!)
  ├─ [N1A] wave-1a-boot-storage-net-users.md   (boot-storage + network-time)
  ├─ [N1B] wave-1b-security-mesh-mig.md        (security-mesh + migration)
  └─ [N1C] wave-1c-desktop-apps-programs.md    (desktop-apps + programs-users)
        │                            │                            │
        └────────────────────────────┴────────────────────────────┘
                                     ▼
Wave N2 (Serial — Full normalizedSpec Parity Lock + r9-rebuild Realizer)
  └─ [N2] wave-2-parity-rebuild-realizer.md
          (project 100% of options, fix stale ventisrv/fossilsrv/migd units, emit all service units)
        │
        ▼
Wave N3 (Serial — Generated Option Reference + Live 2x GREEN Gate)
  └─ [N3] wave-3-docs-and-gate.md
          (docs/r9-nix-options-reference.md + parity/check/test/live switch+rollback 2x GREEN)
```

### Exclusive File Ownership Per Track

| ID | Plan File | Worktree / Branch | Exclusive File Scope | Depends On |
|---|---|---|---|---|
| **N0** | `wave-0-module-split.md` | `../wt-nix-n0` / `feat/nixcfg-module-split` | `nix/modules/r9-node-options.nix`, `nix/modules/r9/*.nix`, `sys/src/lib/r9-nixcfg/src/schema/**` | `main` |
| **N1A** | `wave-1a-boot-storage-net-users.md` | `../wt-nix-n1a` / `feat/nixcfg-boot-storage-net` | `nix/modules/r9/{boot-storage,network-time}.nix`, `r9-nixcfg/src/schema/{boot_storage,network_time}.rs`, `gates/nixcfg/fixtures/*-{boot,storage,net,time,env}-*.nix` | N0 |
| **N1B** | `wave-1b-security-mesh-mig.md` | `../wt-nix-n1b` / `feat/nixcfg-sec-mesh-mig` | `nix/modules/r9/security-mesh.nix`, `r9-nixcfg/src/schema/security_mesh.rs`, `gates/nixcfg/fixtures/*-{sec,roads,enroll,crl,mig}-*.nix` | N0 |
| **N1C** | `wave-1c-desktop-apps-programs.md` | `../wt-nix-n1c` / `feat/nixcfg-desktop-programs` | `nix/modules/r9/{desktop-apps,programs-users}.nix`, `r9-nixcfg/src/schema/{desktop_apps,programs_users}.rs`, `gates/nixcfg/fixtures/*-{bar,webfs,upas,git,toolchain,users}-*.nix` | N0 |
| **N2** | `wave-2-parity-rebuild-realizer.md` | `../wt-nix-n2` / `feat/nixcfg-parity-rebuild` | Merge N1A–N1C + `r9-node-options.nix` (`normalizedSpec`), `r9-nixcfg/src/{schema/mod,merge,emit,pkgs}.rs`, `tools/nixcfg-parity/**`, `examples/r9-rebuild/**` | N1A, N1B, N1C |
| **N3** | `wave-3-docs-and-gate.md` | `../wt-nix-n3` / `integ/nixcfg-coverage` | `docs/r9-nix-options-reference.md`, full verification & live gate | N2 |

---

## 2. Standing Guardrails
1. **Zero kernel or Venus GL edits.**
2. **`#![forbid(unsafe_code)]`** in `r9-nixcfg`, `nixcfg-parity`, and `r9-rebuild`.
3. **100% option projection invariant (enforced in N2/N3):** No user-facing option may exist in `nix/modules/r9/*.nix` without a matching entry in `r9-nixcfg/src/schema/`, a projection in `normalizedSpec`, a parity fixture, and (for every service/boot/program option) a real effect in `r9-rebuild`.
4. **100% backwards-compatibility:** Every existing positive and negative fixture in `tools/nixcfg-parity/src/lib.rs` MUST remain green without weakening any check.
5. **RED -> Implement -> 2x GREEN.** NEVER add AI/Claude attribution trailers to commit messages. Never run `git push` without owner approval.
