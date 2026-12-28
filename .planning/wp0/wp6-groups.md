# WP6 deletion/configuration cutover — planned groups

After WP2–WP5 pass. Orchestrator owns shared deletion/integration; agents own disjoint files.

- A: delete legacy crypto decoders/APIs after consumers migrate: `crypto/src/{cert.rs,crl.rs,`
  `userdir.rs}` legacy `MeshCert`/SignedCrlHeader/RoaringCrl/SignedUsersHeader/fixed-Noise
  leftovers; keep only canonical identity/revision/freshness helpers; move/retain
  `valid_name` needed by canonical directory/RBAC; remove helper re-exports; update crypto
  tests; no aliases/fallback.
- B: remove remaining legacy/interim production modules/tests/fixtures across tool/example
  crates: `roadssrv/**` legacy enrollment/PoP/MeshCert paths, `upas`, `r9-infer`, `meshviz`,
  `tools/perm-suites`, `tools/mig-verify` if in scope; ensure old identifiers only historical
  or deliberate rejection tests; regenerate any remaining fixtures.
- C: Nix + `r9-nixcfg` + r9-rebuild/installer full-width config: remove `vaultVersion`,
  `noiseIkV2`, `offlineV2`, `allowV3Principal`, old group masks/groups64/claimRoleMap,
  `LegacyGroups64` selectors; `mesh.rbac.policySeq` full u64 decimal string; full-width UID
  schema; `nix/modules/r9/{security-mesh,programs-users,boot-storage,node-options}.nix`;
  `sys/src/lib/r9-nixcfg/**`; `tools/nixcfg-parity/**`; `inst/src/wizard.rs`; r9-rebuild
  generation/bootstrap; gates fixtures; tests.
- D: committed fixture regeneration and freshness: `xtask/fixtures/desktop/mesh/*`
  (`glenda.vault`, `login.keys`, `revoked.roar`, `users`, `users.sig`), `gates/nixcfg/fixtures/*`,
  `gates/mesh/*rbac*`, desktop/Android/enrollment fixtures, via canonical generators; add
  freshness checks; no hand-edited signed bytes.
- Specific cleanup discovered during WP4:
  - `sys/src/libstd_r9/examples/factotum/src/proto/noise_ik/legacy_bridge.rs` (transitional
    bridge referencing legacy `MeshCert`/`RoaringCrl`/`userdir` for unowned legacy vault code)
    and remaining legacy parts of `factotum/src/vault.rs` must be deleted once canonical
    profiles cover all paths; no legacy cert/CRL/userdir imports may remain in production.
  - `sys/src/lib/roads/src/wire.rs` mirrors private identity labels (`r9 mesh cert\0`,
    `r9 mesh crl\0`, `r9 mesh groups\0`); export them centrally from `crypto::identity` and
    import instead of duplicating.
  - `port/src/mesh_stats.rs` telemetry OwnerKind u32 and `port/src/reclaim_batch.rs` legacy
    CrlChecker must be migrated/removed in WP4/WP6.
  - `nix/modules/r9/*`, `r9-nixcfg`, `inst`, `r9-rebuild` still have non-RBAC legacy identity
    paths (`MeshCert`, `SignedCrlHeader`, genesis 1A/1B) to remove.
- E: no-compatibility audit agents (read-only): run Appendix C and plan WP6 final regex;
  classify every remaining match (historical/rejection/planning vs production defect);
  inspect Cargo manifests/features/optional deps and remove obsolete gates; confirm no
  aliases/dual readers; report exact file:line classification.
