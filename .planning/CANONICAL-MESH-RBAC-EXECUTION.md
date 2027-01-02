# Canonical mesh and RBAC cutover — execution record

Date started: 2026-12-28
Baseline commit: `6e8fe628fb0417704bebccdf46eb5da057343e1c` (`main`)
Execution worktree: `/Users/neilskinner/code/r9-wt-canonical` (branch `feat/canonical-mesh-rbac`)
Plan: `.planning/CANONICAL-MESH-RBAC-PLAN.md`
Contract: `.planning/CANONICAL-MESH-RBAC-CONTRACT.md`

> **2027-01-01 implementation status (06-22/06-24):** the ticketed certified `LIVE_SWAP` path described in the 2026-12-31 addendum is implemented in `sys/src/lib/r9-domstate`, `sys/src/libstd_r9/examples/domstate`, `port/src/reclaim_batch.rs`, `port/src/exportfs.rs`, `port/src/mesh/certified.rs`, `sys/src/libstd_r9/examples/migd/src/{domstate,engine}.rs`, and `factotum/src/proto/migration.rs` (`EXT_MIGRATION_TICKET`, bit 15, exact 385-byte `R9DSMIG\0`, old-source fencing, atomic used-FID move, unchanged lease generations with zero unrelated revokes, no raw capability tokens or secret service records). Host/model evidence is recorded in `06-22-SUMMARY.md` and `06-24-EVIDENCE.md`; the live certified migration venue is skipped/not claimed. All prior execution records and the historical blanket certified-export `LIVE_SWAP` rejection remain factual for their dated scope and are not rewritten.

## Baseline and preservation

- `git status` on main before worktree creation:
  - Modified (unrelated user work, left untouched in main): `docs/rio-gpui-full-scene/README.md`, `docs/rio-gpui-full-scene/VERIFICATION.md`.
  - Untracked planning material (plan, `.planning/desktop-milestone/*`, debug/ui-review files) left in main; the plan and required planning inputs were copied into the execution worktree.
- Worktree created from `main` at `6e8fe628`. No production code modified before WP0 contract freeze.
- Push is withheld pending owner approval. Commits contain no AI attribution.

## Command log (append-only)

### Baseline

- `git worktree add -b feat/canonical-mesh-rbac /Users/neilskinner/code/r9-wt-canonical main` — success.

## WP0 — contract design and reconciliation

- Status: **exit gate satisfied** (contract frozen before production edits).
- Concurrent read-only research agents launched: naming matrix (A), beacon trust/admission (B),
  unified RBAC schema/evaluator (C), storage/enrollment/migration/fresh-state (D), size and
  fragmentation budget recalculation (E), active guided-provisioning and workflow parity (F),
  file inventory/write-scope audit (G).
- WP0 outputs integrated into `.planning/CANONICAL-MESH-RBAC-CONTRACT.md`; detailed inputs in
  `.planning/wp0/{beacon,rbac,storage,sizes,parity}.md` (and names/inventory when received).
- Contract resolutions:
  - Beacon: `MeshBeacon`/`R9BEACON`, no version; leaf certificate binds Ed25519 signing key at
    144..176 for NODE/NODE|USER (authority layout unchanged); Factotum `!sign` custody and
    `r9 mesh beacon key pop\0` enrollment PoP; verifier requires independent domain/root pin/
    fresh canonical CRL/exact stored credential; admission uses full-width bounded `IdSet64`
    `req_groups` subset. Layout uses 136-byte header; maximum set 984 bytes and maximum frame
    1,184 bytes (overlay 1,224 <= IPv6 minimum-MTU UDP payload).
  - Unified RBAC: `.planning/wp0/rbac.md` adopted: `R9RBAC\0\0`, 208-byte header, 9 sections,
    full-width Principals/Uids/Gids/SetRefs, explicit anonymous/federation mapping, directory
    block `R9GROUP\0`, fixed quota sections, evaluator semantics preserved. Conflicting
    size sketch in `sizes.md` §9 superseded.
  - Identity/storage: `R9IDSET\0`, `R9MC` reserved zero byte 4 + `r9 mesh cert\0`,
    `R9CRED\0\0`, `R9CRL\0\0\0`, `R9US` reserved zero byte 4, `R9LOGIN\0`, `R9GRANT\0`,
    `R9ENROL\0`, `R9QR\0`, `r9enroll://`, `R9POP\0\0\0`, `R9VAULT\0` 53-byte header,
    unversioned storage/publication/claim/expiry/issuer identifiers, `R9PSNAP\0` mandatory
    identity block.
  - Sizes: width-neutral renamed magics leave maxima unchanged; URI raw QR cap 491; beacon
    variable 232..1,184; RBAC image 1 MiB/arena 768 KiB/referenced 2 MiB; fragment counts
    Msg1 33, Msg2 17, ServerDone 50.
  - Guided provisioning: preserve UX/custody/atomicity/idempotent activation/offline join and
    CRL fail-closed recovery; port to canonical artifacts; supersede R9QR1/R9VAULT v1/legacy
    MeshCert/“pinned and profile-v2 unchanged”; old state re-provisioned; re-run evidence.
- Baseline test observations before edits (in execution worktree):
  - `cargo test -p ds --test idset64` — 7 passed.
  - `cargo test -p crypto --test identity --test identity_directory --test identity_envelopes
    --test idset64_vectors --test noise_ik` — all passed (22 identity_envelopes, 4 directory,
    90 identity, 1 idset64_vectors, 2 noise_ik).
  - `cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml` — passed (13 unit, 7 membership,
    7 quota).
  - `cargo test --manifest-path sys/src/lib/r9-identity-store/Cargo.toml --all-features` — passed.
  - `cargo test --manifest-path sys/src/lib/r9-identity-transport/Cargo.toml` — passed (5 framing).
  - `cargo test --manifest-path sys/src/lib/r9-issuer/Cargo.toml` — 8 passed, 2 failed
    (`full_width_boundaries_survive_restart_and_overflow` Busy; `rollback_is_checked...`
    expected Stale) in parallel baseline; recorded, to rerun serially.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml` — passed.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/enroll/Cargo.toml` — passed.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/meshsetup/Cargo.toml` — passed.
  - `cargo test --manifest-path tools/r9term/Cargo.toml --workspace` — passed.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml` — passed
    (98 lib tests + 11 wifi).
- No production code changed during WP0.

## WP1 — identity foundations

- Status: **exit gate satisfied** (focused suites pass; integration audit recorded).
- Wave 1 agents (disjoint ownership, no commit/push):
  - A: `ds` set codec/contract/vectors (`ds/**`, `crypto/tests/idset64_vectors.rs`).
  - B: credential + directory codecs (`crypto/src/identity/{credential,directory}.rs`,
    `crypto/src/identity.rs`, owned tests).
  - C: CRL + login codecs (`crypto/src/identity/{revocation,login}.rs`).
  - D: shared crypto helper separation/compilation analysis (`crypto/src/{cert,lib,mac,key,
    noise_ik}.rs`, `crypto/Cargo.toml`).
  - E: dependent commitments, golden vectors, tamper/old-format rejection tests
    (`crypto/tests/identity_envelopes*`, `crypto/src/noise_ik/v2*` grant renames/vectors).
- Ownership audit: modified files stayed within WP1 ownership (`ds/**`, `crypto/src/{cert,
  key,mac,noise_ik,noise_ik/v2*,identity,identity/*}`, `crypto/tests/{identity*,
  idset64_vectors}`). `git diff --check` clean. No outside writes.
- Implemented: `R9IDSET\0` (8-byte width-neutral) + independent vectors/commitment hashes;
  `R9MC` byte 4 reserved zero + issuer-signed Ed25519 beacon key at 144..176 for
  NODE/NODE|USER + zero 176..192 + label `r9 mesh cert\0`; `R9CRED\0\0`; `R9US` bytes 4/5
  reserved zero + label `r9 mesh users sig\0`; `R9CRL\0\0\0` + `r9 mesh crl\0`; `R9LOGIN\0`;
  `R9GRANT\0` + `r9 mesh grant\0`; shared Ed25519/X25519/hash helpers moved to `crypto::key`
  and `crypto::mac`, with checked heap/streaming Ed25519 path up to 4096 signed bytes.
- Tests run by integrator after agent batch:
  - `cargo test -p ds --test idset64` — 8 passed.
  - `cargo test -p crypto --test identity --test identity_directory --test identity_envelopes
    --test idset64_vectors` — 6 + 5 + 24 + 1 passed.
  - `cargo test -p crypto --test cert --test cert_chain --test crl --test noise_ik` — 5 + 17 +
    4 + 2 passed.
- Rejection search: `rg 'R9IDSET1|R9CRED02|R9CRL002|R9LOGIN3|R9GRANT2|r9 mesh cert v2|r9 mesh crl
  v2|r9 mesh users sig v2|r9 mesh grant v2|R9MSH1' crypto/src ds/src` returns only a deliberate
  old-magic negative test in `crypto/src/noise_ik/v2/tests.rs`. Legacy `crypto/src/cert.rs`/
  `crl.rs`/`userdir.rs` still hold legacy APIs to be deleted in WP6.
- Downstream compile ripple recorded: new `CertificateFields.beacon_signing_pub` field requires
  update of struct literals in WP2/3/4 consumers/tests; WP2/3/4 agents assigned accordingly.
- Remaining WP1 work: none in focused suites; dependent fixtures in downstream crates are
  regenerated in WP2–WP5.

## WP2/WP3 — issuance/enrollment and unified RBAC (exit gates recorded below)

- WP2 state: WP2-1..7 plus integration fixes complete; meshsetup 3+1+8 tests passed, enroll
  5+10 passed, enrollsrv 7+9 passed, desktop fixtures regenerated with companion staged by
  WP6-A, factotum profile/!sign integration reconciled (meshsetup/meshkey tests). Known
  gaps: online enroll `pop`/client canonical profile selection remains provisional (uses
  `profile=<dom>` selector and test stops before handshake); Android Kotlin not host-compiled;
  enroll/spend host APIs/cross-target cfg noted for WP8.
- WP6 wave launched: B1 legacy crypto/factotum deletion; B2 domctl/r9-rebuild/roadssrv
  cleanup; C telemetry meshviz/mesh.rs full-width reconciliation; D read-only no-compat
  audit. WP7 docs swarm launched concurrently (identity, discovery/installer, RBAC/Roads/
  telemetry, 9P/architecture/desktop/security, reference/guide, minimega); history/
  HowItWorks/checker integration follow.
- WP6-A done: central `crypto::identity::wire` owner exported canonical magics/labels and
  identity modules import it (canonical bytes unchanged; crypto 162 tests passed); r9-roads
  re-exports central labels; desktop profile companion staged in both arch desktop-base
  manifests + parity fixture list; mig-verify migrated to canonical R9PSNAP\0/R9LOGIN\0
  (19 tests passed); mig orchestration Python/README canonical; telemetry R9MS 104/R9CF 152
  full-width owner layout in port + mesh_stats tests (meshviz/docs reconciliation assigned
  to WP6-C/WP7). Remaining: port/src/mesh.rs narrow owner callers assigned WP6-C.
- WP5-E done: migctl canonical full-width descriptors/CLI/subset/full-ref CRL eligibility;
  16 drain tests + fixture example build/CLI check passed; discovery gate scripts/fixtures/
  manifests/rio docs updated; live QEMU/minimega gates NOT run (no venue; recorded pending);
  unowned gate fixtures still stale (`gates/nix/mesh-discovery-{a64,x64}.nix`,
  `nix/launch/r9-vm.sh`) and tracked for WP6.
- WP7 docs E done: documentation guide updated with one-canonical rules/terminology checker;
  reference decisions/glossary/source-map/status/self-hosting rewritten and terminology-clean.
- Immediate integration checks:
  - `cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml` — 22 lib + 9
    rbac gates + 3 membership + cli/qr passed.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/meshsetup/Cargo.toml` — 3 lib + 1
    cli + 8 provisioning passed after !sign/ctl ordering integration.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/enroll/Cargo.toml` — 5 lib + 10
    offline passed after canonical segmented RPC/cred install integration.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/meshviz/Cargo.toml --test probe`
    — 10 passed after canonical terminal dial adaptation.
  - `cargo test -p crypto` — all 162 passed (including beacon/vector tests).
  - `cargo test -p port --test pgrp_table_test --test fdgrp_growth_test` — 15 + 13 passed;
    port lib tests passed except closed-SID expectation fixed.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/migctl/Cargo.toml` — 16 passed.
  - `cargo test --manifest-path tools/mig-verify/Cargo.toml` — 19 passed.
  - `cargo test --manifest-path tools/perm-suites/Cargo.toml` — 17 passed twice.
  - `cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml` full — all passed.
  - `cargo test --manifest-path tools/nixcfg-parity/Cargo.toml` — options 6 + rbac 3 +
    parity 7 + desktop_content 9 passed.

## WP2/WP3 — detailed agent results (historical log)

- Wave 2 agents launched concurrently with disjoint ownership:
  - WP2-1: `r9-issuer`, `r9-identity-store` persisted formats/labels.
  - WP2-2: Factotum vault/protected profiles (`vault.rs`, `vault/**`).
  - WP2-3: `domctl`/`enroll`/`enrollsrv` canonical issuance/enrollment flows, feature removal.
  - WP2-4: guided provisioning (`meshsetup`, `inst`, `r9-rebuild` canonical artifacts).
  - WP2-5: `r9term-proto`, `r9term-android-ffi`, Android Kotlin canonical enrollment.
  - WP2-6: `r9term-desktop` canonical enrollment/profile persistence.
  - WP3-core: unified `r9-rbac` schema/codec/evaluator/membership rewrite.
- WP3 consumers (`domctl` RBAC, `port`/`fossil`/`roads`/`chat`, `r9-nixcfg`, parity fixtures)
  follow after the core API compiles.
- Delegated-risk note: agents were instructed to follow
  `.planning/CANONICAL-MESH-RBAC-CONTRACT.md` over conflicting `names.md`/`sizes.md` sketches.
- Completed so far in wave 2:
  - WP2-1 (`r9-issuer`, `r9-identity-store`): canonical `R9ISSU\0\0`, `R9PAIR\0\0`,
    `R9LIST\0\0`, `R9WIT\0\0\0`, `R9ACK\0\0\0`, witness/pin labels; old-format rejection
    tests; fixed parallel-test lock inheritance flake by serializing lifecycle tests.
    `r9-issuer`: 2 unit + 11 lifecycle passed (10 repeated parallel runs). `r9-identity-store`:
    15 unit + 1 custodian passed.
  - WP2-7 (`crlsync`): replaced legacy `R9CR` with canonical `R9CRL\0\0\0`
    `VerifiedCrl`/`CrlState` sync, root-pin parsing with explicit `issuer=`, installed-state
    re-verification, rollback/freshness/forgery rejection; 8 tests passed. Integration note:
    canonical `mesh_ca` key lines now require `issuer=<32hex>`; meshsetup/domctl/factotum
    fixtures/generators must be reconciled.
  - WP2-2 (Factotum vault/profiles): `R9VAULT\0` (53-byte header, version removed),
    canonical KDF labels, `mesh_id` payload, canonical companion `R9CRED\0\0`, module
    `vault::identity`; 23 vault tests passed in shadow; integrator fixed unowned
    `proto/noise_ik_v2/tests.rs` CertificateFields beacon key and verified 23 vault tests
    pass. Remaining: committed desktop vault fixture regeneration; `terminal_login_v2`
    rename in WP4.
  - WP2-5 (r9term-proto/Android): `enrollment_v2` → `enrollment` (no legacy qr_enroll),
    canonical `R9ENROL\0`/`R9QR\0`/`r9enroll://`/491 raw/666 URI, Android FFI canonical
    verification/companion flow + Kotlin prefs/companions/`r9_profile`; proto 34 unit +
    10 integration, android-ffi 20 unit passed. Integrator updated
    `managed_profiles.xml`/`strings.xml` to `r9_profile`/`profile`.
  - WP2-6 (desktop): canonical profile fields/digest companions/atomic writes, canonical
    enrollment parse/SAS, removed legacy pinned mode; 33 unit + 8 enrolled + 1
    enrolled_cpusrv passed. Enrolled session returns explicit WP4 Noise transport
    dependency (no legacy fallback). Full r9term workspace tests passed.
  - WP3-core: unified `R9RBAC\0\0` schema/codec/evaluator/membership in `r9-rbac`
    (`wire.rs`, `codec.rs`, rewritten `lib.rs`, `quota.rs`, `membership.rs`, removed
    `membership/wire.rs`); 6 unit + 8 canonical_codec + 7 membership + 8 quota = 29 passed.
    Old APIs removed; consumer ripple documented. Removed debug temp test.
  - Integrator integration fixes for WP3-core + identity-store: updated identity-store
    tests to canonical directory/label arena limits (max user-row directory fits; max
    group-label directory rejects Limit) and schema-valid same-sequence collision mutation;
    `r9-identity-store --all-features` now 15 unit + 1 custodian passed.
  - WP2-3 (domctl/enroll/enrollsrv): canonical `invite`/`issue`/`stage`/`provision` modules,
    features removed, `r9-enroll-v2`→`r9-enroll` moved to `enroll/r9-enroll`, canonical
    `R9ENROL\0`/`R9QR\0`/`r9enroll://`/`R9POP\0\0\0`/`R9CLAIM\0`/`R9EXPR\0\0`/issuance
    approval; default canonical enrollsrv claim/pop route backed by durable state; legacy
    wire_bundle/cert_signer/crl/pop_tracker removed. Tests: enroll 5 lib + 10 integration,
    enrollsrv 7 lib + 9 issue, domctl lib 22 + cli/qr e2e 2 passed; full domctl suite blocked
    pending WP3 RBAC tests. Known dependency: enroll POP issuer placeholder awaits WP4
    meshsession verified identity; enrollsrv host APIs need r9 cross-target cfg handling.
  - Factotum integration check: `cargo test ... --lib` 98 passed, 1 ignored, 3 failed
    (stale `glenda.vault` fixture; two `proto::noise_ik_v2` membership/RPC tests awaiting
    WP4 canonical noise/profile + policy fixture migration).
  - WP3 consumer agents launched: domctl RBAC + r9-nixcfg/parity; port/fossil/fossilsrv;
    roads/roadssrv/chat/upas/r9-infer/meshviz/perm-suites.
  - WP3-2 done (domctl RBAC + nixcfg/parity): canonical rbac_wire re-exports/codec use,
    compiler/command full-width claims/SetRefs/projections/quota, `policySeq` decimal
    string, groupCeiling/groupClaims, old groups64/allowedGroups64Ceiling/claimRoleMap
    rejected; domctl lib/test suites (22 lib, 9 gates, 3 membership) passed; r9-nixcfg
    lib 171/desktop 32/hardware 13/pkgs 16/roundtrip 1/rbac 3 passed; options 6 pass/1 fail
    only stale generated option reference; nixcfg-parity rbac 3 passed, parity/desktop_content
    blocked by WP6 Nix module still emitting numeric `policySeq`. Tools/perm-suites old domctl
    wrapper imports assigned to WP3-4.
  - WP3-2 integration note: `option_reference_matches_generated_markdown` and parity tests
    require WP6 Nix `security-mesh.nix` `policySeq` string change + regenerated
    `docs/r9-nix-options-reference.md`; tracked.
  - WP2-4 done (guided provisioning): meshsetup canonical `R9MC`/`R9CRED\0\0`/`R9IDSET\0`/
    `R9US`/`R9CRL\0\0\0`/`R9ENROL\0`/`R9QR\0`/`r9enroll://`/`R9VAULT\0`/`mesh_id`
    profile+companion; inst canonical offline file+verification QR staging; r9-rebuild staged
    join canonical and rejects legacy. Tests: meshsetup 3 lib+1 cli+8 provisioning passed;
    r9-rebuild all suites passed (31+13+17+15+21+7+8+17+14+11+28); inst passes except one
    unrelated schema failure `widget.rs::desktop_controls...` (`services.desktop.ornaments`).
    Integration notes: factotum ctl/cpusrv must accept canonical `mesh_ca issuer=`/
    `mesh_id cred=`/`required_groups=`; grid non-staged r9-rebuild join parser needs manifest
    deps owned by WP4/WP6; unchanged legacy genesis 1A/1B in r9-rebuild awaits WP6.
  - WP6 Nix/config cutover agent launched early to unblock WP3 parity and owners exclude
    port/fossil/roads/chat/upas/r9-infer/meshviz/perm-suites; owns Nix modules, r9-nixcfg,
    parity, r9-rebuild generation/bootstrap, inst wizard, gates/nixcfg fixtures, generated
    option reference.
  - Domain-level migration checks: `-p fossil --test rbac` 9 passed; `-p port --test
    quota_enforcer` 7 passed; `-p port --test exportfs_rbac_reclaim` 24 passed; `-p port
    --test mesh_stats_namespace` 4 passed.
  - WP3-3 done (port/fossil/fossilsrv): canonical decoded policy/full-width identity migration
    in fossil, fossilsrv canonical directory-backed loader, port exportfs/mesh/quota/reclaim/
    forward/certified bindings, quota owner keys full width; tests: fossil 9, port targeted
    43 + aead_p6c_forward 10 + reclaim_batch_test 6, fossilsrv 32 passed. Integration fixes:
    added beacon_signing_pub to port/src/principal_tests.rs + port/tests/proc_mig_test.rs;
    `cargo test -p port --lib` 674 passed, 2 ignored. Remaining notes: mesh_stats telemetry
    OwnerKind u32 awaits WP4/6; reclaim legacy cert CrlChecker awaits WP4 canonical CRL.
  - WP3-4 done (roads/roadssrv/chat/upas/r9-infer/meshviz): canonical credentials/CRL/
    services/full-width callers; roads 6, roadssrv 29, upas 24, chat 22, meshviz 66,
    r9-infer guardrail 6 + vfs 6 passed. `tools/perm-suites` source migration still pending
    (new narrow agent assigned). r9-roads temporarily mirrors three private identity labels
    (`r9 mesh cert\0`/`crl\0`/`groups\0`) pending central export; beacon-key custody for
    Roads claim/propose uses deterministic valid key pending WP4/factotum integration.
  - WP3 exit gate **satisfied**: perm-suites canonical migration (17 tests twice),
    Nix/r9-nixcfg/parity full-width checks (options 7, parity 7 incl bit-exact/flake,
    desktop_content 9, rbac 3, security_mesh 4) and all consumer tests pass; old RBAC
    rejection coverage in core/domctl/port/fossil/fossilsrv/perm-suites.
- WP4 wave launched concurrently (with Nix/perm-suites agents still running; ≤8 active):
  A crypto root Noise/grant; B identity-transport framing; C Factotum canonical RPC/profiles
  + desktop fixture regeneration; D meshsession/cpusrv canonical transport/CPU paths;
  F identity-bearing migration; G r9term/Android session + rx/rexexec. WP4-E (kernel
  mount/export/aead/RBAC parity) launched after WP4-B slot freed. Group plan:
  `.planning/wp0/wp4-groups.md`.
- WP6 Nix/config agent done: removed vaultVersion/noiseIkV2/offlineV2/allowV3Principal/
  authority group masks from Nix modules/schema/emit/JSON; `mesh.rbac.policySeq` decimal
  string; full-width `users.principals.*.uid` decimal strings through Nix/Rust/inst/
  r9-rebuild; regenerated option reference/fixtures; r9-nixcfg full suite (173 lib, 32 desktop,
  13 hardware, 16 pkgs, 7 options, 3 rbac, 1 roundtrip, 4 security_mesh) passed; parity
  options 6 + rbac 3 passed. Integrator fixed non-owned `nix/lib/eval-r9-fleet.nix` group
  registry removal, `gates/nixcfg/parity-fixtures.nix` unknown-group case, gate node
  `allowV3Principal` lines, README retired code; `nixcfg-parity` parity 7 passed including
  bit-exact and flake check.
- WP4-B done: canonical transport magics/bounds/headers/ServerDone validation, 7 tests passed.
- WP4-A done: root `crypto::noise_ik` canonical API (v2 module removed, legacy fixed Noise
  removed), canonical grant constants/vectors, crypto suites 42 lib/noise_ik passed; all
  crypto tests passed. Consumers remain mid-migration.
- WP5-A done: `crypto::beacon` canonical module (`MeshBeacon`, no versioned alias,
  `R9BEACON` 136-byte header/232..=1184 frame/984-byte set/limits/PoP/subset admission,
  checked Ed25519); crypto lib 37 + beacon integration 11 passed.
- WP3 perm-suites done: canonical directory/credential/CRL/RBAC fixtures and callers;
  17 tests passed twice (canonical_rejections 3, suites 3/3/3/5).
- WP4-C done (Factotum): canonical root Noise segmented RPC `start proto=noise_ik`,
  profile `-P/--profile`, canonical mesh_ca issuer=/credential/profile/CRL/directory/login/
  supervision and fixture regeneration (glenda.vault/login.keys/revoked.roar/users.sig +
  digest companion); factotum 75 lib + 1 bin + 11 wifi passed. Notes: transitional
  `proto/noise_ik/legacy_bridge.rs` + remaining legacy `src/vault.rs` code/beacons must be
  removed in WP6; companion fixture must be added to desktop-base manifests; console login
  now fails closed for legacy profiles. Integrator fixed unowned vault/identity root import.
- WP4-E done (kernel mount/export/aead/RBAC): port production migrated to root Noise,
  canonical grants/credentials/CRLs, canonical segmented RPC/server_done, unified RBAC/quota
  in certified export/mount, removed fixed SEAM_SECRET/export-v2/mount-v2 legacy paths;
  certified ops support walk/open/read/write/create/remove/stat/wstat/clunk/stream/tsync with
  RBAC/quota; canonical reclaim CRL full refs; tests: exportfs_rbac_reclaim 26, quota 7,
  aead_exportfs 6, aead_lease 11, aead_p6c_forward 10, reclaim_batch 8, audit/mesh/telemetry/
  pager passed; port lib 669 passed/1 fail (principal closed-SID expectation fixed by
  integrator). Parity note: mesh export CLI still restricted boot subtree/read-only/arbitrary
  root arg absent; underlying ExportVfs/SimpleVfs support writable ops; #M loopback test seam
  separate.
- WP5-C Factotum beacon done: canonical sign/verify using crypto::beacon, independent !sign
  Ed25519 keygen, install cert binding both keys, profile !priv+!sign storage, PoP helper/
  replay rejection, fresh canonical CRL/both refs/UID checks; factotum 86 lib+1 bin+11 wifi
  passed. Integrator extended factotum meshkey install to permit verified explicit
  server seeds from local ctl restore (rejecting mismatches; keygen remains factotum-random).
  Integration update in progress for meshsetup joined vault !sign; enroll/desktop/Android
  profile beacon-key supply still pending cross-owner reconciliation; historical vault
  fixture regenerated.
- WP5-D discover done: canonical MeshBeacon/full refs/IdSet64 subset admission, canonical
  segmented Noise dial, exact buffers 1237/1224, relay exact bytes/cache, health/roaming/
  CRL refresh fail-closed, canonical CLI; 20 lib + 5 main tests passed.
- WP5-A crypto beacon module done (crypto lib 37 + beacon 11 passed).
- WP5-B beacon crate done: canonical `MeshBeacon` re-export, full refs/bounded frames/CLI/
  RPC helpers/tests; 15 unit + 6 integration passed; no MeshBeaconV1 remains there.
- WP5-C Factotum beacon signing/verification/key custody agent launched; WP5-D discover
  canonical agent launched; WP5-E migctl/descriptors/gates agent launched.
- WP4-G done (r9term/Android/rx): removed legacy fixed handshake/handshake auth from
  r9term-proto, added canonical `EnrolledCredentials`/`run_enrolled_phase1` using
  `r9mesh\0\0`, canonical credentials/Noise/grant; desktop/android enrolled sessions now
  run canonical bootstrap (no WP4 stub); full-width SessionInfo; `rx`/`rexexec` fail closed
  with explicit retirement message (no legacy fallback; owner acknowledgment required per
  contract). r9term workspace: proto 36+10, android-ffi 20, desktop 33+8+1, draw/vfs all
  passed; nettools remote::exec 3 passed. Known gaps: offline desktop/Android profiles have
  no canonical CRL snapshot artifact; enrolled client uses canonical chain/grant validation
  while server enforces live CRL; canonical profile options remain `--profile`.
- WP4-F done (identity-bearing migration): canonical `R9PSNAP\0` envelope with reserved-zero
  version/reserved fields + mandatory `R9LOGIN\0` identity block, `decode_with_identity`
  only, old R9PSNAP1 v1/v2/v3/R9LOGIN3/anonymous/missing/closed-SID/one-use grant rejection;
  devproc capture requires identity, principal/resume closed-SID/check_target/target live
  policy rechecks, factotum migration root Noise/canonical snapshot, migd/is4live canonical;
  tests: port migration_wire 29, proc_mig 8, proc_snap 10; migd 10+1+14+8; is4live check
  pass; factotum migration test pass. Integrator fixes: resident.rs snapshot version bytes
  corrected to `[0,0]`; port unit test signatures/canonical identity and pgrp/fdgrp tests
  updated for mandatory identity block. Remaining: factotum main live-handoff note, tools/
  mig-verify old snapshot APIs/GPU compile errors, gates/mig Python/README old R9PSNAP1,
  port principal_tests current_allows closed-SID reuse adjusted.
- WP4-C fixture regeneration added desktop profile companion
  `6b70baddf63ae9a4bca00cba2ac9ef2758a7e95db2e0ab91b76a6b4162fe9b6f`; WP6 must stage it in
  desktop-base manifests.
  - WP7 tooling started early (isolated from production/docs): created
    `tools/check-docs-terminology.py` with self-test and `tools/tests/test_check_docs_terminology.py`
    (2 tests passed); wired into `.github/workflows/publish-wiki.yml`. Baseline check output
    saved at `.planning/wp0/terminology-baseline.txt` (354 findings across current docs).
    WP7 disjoint page group plan saved at `.planning/wp0/wp7-groups.md`; WP4/WP5/WP6 group
    plans saved alongside.

## WP6–WP8 final integration and verification (2026-12-28)

Snapshot: branch `feat/canonical-mesh-rbac`, baseline `6e8fe628` plus uncommitted
worktree changes in `/Users/neilskinner/code/r9-wt-canonical`. No commits, pushes,
wiki publication, or changes to the main worktree were made.

### WP6 legacy removal and final cleanup

- WP6-B1/B2/C/E completed: legacy `crypto::{cert,crl,userdir}` APIs/tests deleted and
  helper imports moved to `crypto::{key,mac}`; Factotum `legacy_bridge` and legacy vault
  paths deleted; `domctl` legacy CA/CRL/directory CLI and tests removed; `r9-rebuild`
  legacy unstaged genesis/claim paths removed (canonical staged `meshsetup` state
  required); telemetry widened to canonical R9MS 104 / R9CF 152 explicit full-width
  owners; RBAC/telemetry/discovery/join/installer fixtures and launcher/gate scripts
  migrated to canonical artifacts; obsolete `inst` `gui` feature removed; `shell-ext`
  retained because active consumers require it (`cargo xtask check`/`clippy` cover it).
- WP6-D audit saved at `.planning/wp0/wp6-audit.md`. Integrator fixes after the audit:
  - `r9-rbac` imports `crypto::identity::valid_name`; exact deletion of legacy modules
    and positive legacy tests.
  - Removed `InviteSummary.groups_mask` display mask (`domctl`, `meshsetup`, tests);
    removed obsolete `paint_enrollment_card` alias; removed `domctl` legacy test
    instructions in `enroll` output and stale `meshsession` peer doc comment.
  - Removed Factotum `CrlCompat` transitional legacy view; removed Android FFI
    `SessionInfo.legacy` compatibility slot and dead legacy transport writer.
  - Telemetry gate A/B now loads hex-encoded `users`/`users.sig` and uses the canonical
    `#m/ctl rbac-hex <policy> <key> [<users> <users.sig>]` explicit hex transport form;
    `two-vm-telemetry.expect` asserts 104-byte R9MS rows.
  - `nix/launch/{vm,plan}.nix` supply `meshsetup`; `r9-vm.sh` resolves it from
    `R9_MESHSETUP`, plan supply, PATH, or build fallback.
  - Canonical target (`target_os = "r9"`) portability fixes so all listed userland
    programs build cross-target: `r9-identity-store/src/storage.rs`,
    `enrollsrv/src/issue/{durable.rs,durable/delivery.rs}`, and Factotum `main.rs` now
    use r9 filesystem traits/identity helpers and portable file identity checks.
    `x86_64/src/proc_mig.rs` now canonical principal restore and structural checks.
  - `xtask/src/test9p.rs` lists canonical `identity` tests instead of deleted `cert`;
    `xtask/manifests/{amd64,arm64}/suite.toml` regenerated from chain manifests;
    `meshviz` and `r9-infer` manifests mark lib/bin `test = false` for their integration
    suites so `test-user` strict zero-test accounting passes.
  - `inst` widget supports canonical desktop `ornaments.*` leaves and its join staging
    test supplies the canonical client signing key.
- Remaining old-identifier matches after final Appendix A/B/C sweeps:
  - production non-test matches are deliberate fail-closed rejection guards or negative
    test literals (`factotum`, `discover`, `beacon`, `fossilsrv`, `r9-roads`, `r9-nixcfg`,
    `port`, `tools/r9term`, `tools/mig-verify`, `crypto/tests`, etc.);
  - canonical docs matches are approved canonical names/independent namespaces
    (`R9MC`, `R9VAULT\0`, `R9CPU1`, `R9-RBAC-01`/`R9-ROADS-01`) or descriptive links to
    frozen/historical records;
  - old wire identifiers in design/planning records outside the canonical publication
    set remain historical only. No production alias/fallback/dual decoder found.
- Current fixture validation: desktop mesh fixture bytes canonical (`R9VAULT\0`,
  `R9CRED\0\0`+`R9MC`, `R9CRL\0\0\0`, `R9US`); `gates/mesh/rbac-telemetry.nix` (`R9RBAC\0\0`
  seq 1) and `rbac-telemetry-requota.nix` (seq 2) compile/sign; `join.r9join` canonical
  `R9ENROL\0` bundle (724 bytes) plus `join.r9qr`; installer TSVs/gate updated and
  `bash gates/installer/validate-fixtures.sh` PASS.

### WP7 documentation rewrite

- Groups A–J completed: identity formats; discovery/enrollment/domains/CPU/installer;
  RBAC/Roads/telemetry/storage/rc; 9P/architecture/desktop/testing/security; reference/
  guide; minimega suite; history groups; and `HowItWorks.md`. Group K checker integrated
  and validated.
- Final documentation checks:
  - `python3 tools/check-docs-terminology.py` — `78 files clean` (canonical scan).
  - `python3 tools/check-docs-links.py` — `76 canonical pages, all links valid and reachable`.
  - `python3 tools/check-mermaid.py` — `166 diagrams rendered successfully`.
  - `python3 tools/publish-wiki.py --destination <temp> --repository owner/repo --sha "$(git rev-parse HEAD)"` — prepared 77 pages, exit 0.
  - Appendix C.2/C.4/C.5/C.6 searches clean; C.1/C.3/C.7 remaining matches reviewed as
    canonical names, canonical labels, or descriptive historical/record links.
  - Docs venue status records the loopback host gate pass and keeps guest/minimega/
    physical venues pending.

### WP8 verification evidence (commands executed on the worktree)

Focused host suites (all exit 0):
- `cargo test -p ds --test idset64` — 8 passed.
- `cargo test -p crypto` — 127 passed across 16 result groups (includes identity,
  identity_directory, identity_envelopes, idset64_vectors, noise_ik, beacon, crl,
  session, keys, vectors, doc-tests).
- `cargo test --manifest-path sys/src/lib/r9-issuer/Cargo.toml` — 14 passed.
- `cargo test --manifest-path sys/src/lib/r9-identity-store/Cargo.toml --all-features`
  — 16 passed.
- `cargo test --manifest-path sys/src/lib/r9-identity-transport/Cargo.toml` — 7 passed.
- `cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml` — 29 passed.
- `cargo test --manifest-path sys/src/libstd_r9/examples/beacon/Cargo.toml` — 21 passed.
- `cargo test --manifest-path sys/src/libstd_r9/examples/discover/Cargo.toml` — 25 passed.
- `cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml` — 98 passed,
  1 ignored.
- `cargo test --manifest-path sys/src/libstd_r9/examples/meshsession/Cargo.toml` — 27 passed.
- `cargo test --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml` — 46 passed,
  1 ignored.
- `cargo test --manifest-path sys/src/libstd_r9/examples/enroll/Cargo.toml` — 15 passed.
- `cargo test --manifest-path sys/src/libstd_r9/examples/enrollsrv/Cargo.toml` — 16 passed.
- `cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml` — 36 passed.
- `cargo test --manifest-path sys/src/libstd_r9/examples/meshsetup/Cargo.toml` — 12 passed.
- `cargo test --manifest-path sys/src/libstd_r9/examples/crlsync/Cargo.toml` — 8 passed.
- `cargo test --manifest-path sys/src/libstd_r9/examples/migctl/Cargo.toml` — 16 passed.
- `cargo test --manifest-path sys/src/libstd_r9/examples/meshviz/Cargo.toml` — all passed
  (13 wire tests plus app/collector/coverage/layout/probe/stress/view; full run exit 0).
- `cargo test --manifest-path sys/src/libstd_r9/examples/r9-infer/Cargo.toml` — passed.
- `cargo test --manifest-path tools/r9term/Cargo.toml --workspace` — 152 passed.
- `cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml` — 249 passed.
- `cargo test --manifest-path tools/nixcfg-parity/Cargo.toml` — 26 passed.
- `cargo test --manifest-path tools/perm-suites/Cargo.toml` — 17 passed.
- `cargo test --manifest-path tools/mig-verify/Cargo.toml` — 19 passed.
- `cargo test -p fossil --test rbac` — 9 passed.
- `cargo test -p port --test exportfs_rbac_reclaim --test proc_snap_wire_v2_test
  --test proc_mig_test` — 44 passed.
- `cargo test -p port --lib` — 670 passed, 2 ignored (from WP6-C run; final port lib
  verified by `cargo xtask test`).
- `cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml`
  — all suites passed after WP6-B2: 31 lib + activation 13 + cli 17 +
  factory_reset 15 + generation 21 + hooks 7 + installer_routing 8 + lb2 18 + nvram 14 +
  packages 11 + supervisor 28.

Workspace/userland/tooling gates (all exit 0):
- `cargo xtask test` (includes `test-9p` and `test-user`) — passed; final host summary
  `test-user: r9term-android-ffi: 20 tests in 0.01s`; `test-9p` 70 legs / 824 passed;
  `test-user` 1295 passed, 2 ignored across 50 result groups.
- `cargo xtask test-9p` — 70 result groups, 824 passed.
- `cargo xtask test-user` — 50 result groups, 1295 passed, 2 ignored.
- `cargo xtask check` — passed.
- `cargo xtask clippy` — passed (warnings only).
- `cargo check -p x86_64` is not the kernel build path here (host cargo resolver panic);
  x86_64 kernel crate is compiled by `cargo xtask check`/`clippy` and cross-target
  userland builds.
- `bash gates/mesh/is4-clients.sh` — passed (desktop/Android loopback client gate; 1 e2e
  test `desktop_and_android_profiles_close_on_witnessed_revocation`).

Cross-target builds (all 26 exit 0, including final re-run after last edits):
- `cargo xtask std --arch {aarch64,x86-64} --program <p>` for `<p>` in:
  `beacon discover domctl enroll enrollsrv factotum meshsetup cpusrv exportfs crlsync
  migd migctl is4live` — 26/26 passed.

Fixture/tool checks:
- `bash gates/installer/validate-fixtures.sh` — `validate-fixtures: PASS`.
- `bash -n` on edited shell gates/launcher scripts; `nix-instantiate --parse` on edited
  Nix files; `python3 -m py_compile` on edited Python tools — passed.
- `git diff --check` — clean.

### Skipped / unrun venues and owner-review limitations

- **Not run (venue unrun/not available in this pass):** QEMU live gates
  `boot-r9-mesh-discovery-{a64,x64}`, `boot-r9-mesh-telemetry-{a64,x64}`,
  `boot-r9-mesh-two-vm-{a64,x64}`, `boot-r9-cpu-session-x64`, ARM64 certified-session
  guest `gates/mesh/is4-live-a64.sh` variants, general two-guest migration gates,
  native minimega cluster scenarios (no implementation/CI lane in checkout), physical
  Raspberry Pi/Orange Pi/desktop/Android hardware. QEMU binaries exist in the Nix store
  but no full guest/kernel venue run was executed.
- **Known live-gate wiring gaps recorded honestly:** launcher/gate revoked-CRL fixture
  generation still fails closed with an explicit dependency message (`meshsetup` has no
  revoke command); live guest protected-profile/CRL staging remains a venue dependency;
  the telemetry gate host side now stages hex users/sig for the canonical live loader but
  the QEMU venue remains unrun.
- **Parity/owner decisions still open:** `#m/ctl export`/`mount` canonical path is rooted
  at the mapped user's `/usr/<user>` boot subtree and `RootVfs` refuses write/create/
  wstat/remove; underlying `ExportVfs`/`SimpleVfs` support writable operations and RBAC/
  quota tests pass, but arbitrary-root/writable `#m` parity has no CLI mode and requires
  explicit owner review/acknowledgment per contract. `rx`/`rexexec` commands fail closed
  with explicit retirement messages pending an owner retirement decision or canonical
  protected-profile port.
- **Enrollment/client evidence limits:** canonical offline/guided/desktop/FFI flows are
  host-tested; online enrollment host test stops before a full live gateway handshake
  (server claim/issue tests cover the service), and Android Kotlin code is not
  host-compiled in this environment.
- **No production deployment evidence:** no external witness/HSM deployment, live
  multi-domain ceremony, or physical-device provisioning was run.
- Final owner review remains pending; no commit, push, or wiki publication was performed.

## Full-parity owner-approved continuation (2026-12-28, postdates WP6/WP8)

### Initial state (append-only; preserved dirty cutover)

- Repository `/Users/neilskinner/code/r9-wt-canonical`, branch `feat/canonical-mesh-rbac`,
  HEAD `6e8fe628 ci: allow mermaid rendering on GitHub runners`.
- Worktree intentionally dirty with the completed canonical cutover (modified/deleted/untracked
  files listed by `git status --short` at start of this continuation). All existing changes are
  preserved; no commit, push, reset, rebase, clean, or history change was performed.
- Prior WP6/WP8 entries above are unchanged. The owner decision below occurred **after** the
  legacy deletion recorded above; it is not retroactive authorization for that deletion.

## WP-A — freeze parity interfaces and test assignments

- Status: **complete** (contract addendum appended before production edits).
- Approved owner direction: `.planning/CANONICAL-EXPORT-REXEC-FULL-PARITY-PLAN.md` and OD-1–OD-15.
- Contract amendment: `.planning/CANONICAL-MESH-RBAC-CONTRACT.md` §9 records the dated addendum,
  export grammar, namespace/FID interfaces, resume-selector encoding (`EXT_RESUME_SELECTOR` is
  reserved bit 10, 32-byte advisory value on `Rattach`/rebind `Tattach`), detached TTL
  300,000 ms / 32 entries, quota/lease registries (`(domain,issuer)` + `LeaseObjectId
  {dev,devno,qid_path}`), bounded `NamespaceIndex` (32×1024) / `RenameGate`, successor
  Reloading linearization and write-to-read downgrade, rexec CLI/config/record/process rules,
  and added negative requirements.
- Frozen mechanical details:
  - Resume selector: server-generated opaque 32-byte value distinct from `cap_token`, emitted
    only in authenticated `Rattach` ext bit 10, presented only on fresh authenticated rebind
    `Tattach`, rotated on adoption, single-use, never raw old token.
  - Detached retention: 300,000 ms, max 32 per listener; expiry clunks FIDs/releases quota,
    leases, telemetry and VFS.
  - Quota: process-wide bounded registry keyed `(domain[16],issuer_id[16])`; one shared
    `Arc<PrincipalMeterTable>` per authority, full origin identity in owner key.
  - Leases: one retained `LeaseHub` per `(domain,issuer)`; object id `LeaseObjectId
    {dev:u32,devno:u32,qid_path:u64}` excludes `qid.vers`; object-scoped broker methods
    with qid-path defaults for existing mocks; policy downgrade API.
  - Coordination: `NamespaceIndex` key `(connection_id,fid)` with path/scope/object/lease/open
    metadata, cap 32×1024; `RenameGate` shared ordinary / exclusive bounded-wait rename.
  - Successor: validate staged snapshot first; enter Reloading; drain admitted ops; reprepare
    FID perms and downgrade leases (5s ack bound, fence only offender); atomic install; close
    identity/effective-set-changed sessions; invalid/rollback closes all.
  - Listener ownership: ctl validates syntax/blueprint under iseve, blocks in bounded accept
    loop; mapped-user worker reconstructs fresh namespace/root per connection, per-connection
    Factotum RPC/credential/VFS/FID/RPC state; shared only quota/lease/publication/listener
    registry; 32 active cap with backpressure; fatal root/trust/clock closes all.
  - Rexec: `Service::Rexec`, aname `rexec`, `cpu_access`, fixed mapped account, no capuse,
    frozen CLI/config/6 record kinds/64 KiB body, listen 32-child/watchdog/fd2 sink, server
    mandatory per-packet/idle guards, no fabricated client CRL claim.

### Named test assignments (from plan §6 matrices)

| Parity capability | Named test target / cases | Owner |
|---|---|---|
| Export root/mode/telemetry grammar, root=/home/nested/file/missing/options | `port/tests/certified_export_parity.rs`: `export_control_requires_explicit_root_and_ordered_options`, `export_root_slash_and_arbitrary_nested_tree_resolve_under_mapped_user`, `export_rejects_missing_nonexistent_file_and_escape_roots`, plus mesh unit tests in `port/src/mesh/certified.rs` | B1/B4 |
| NamespaceBlueprint reconstruction, isolation, unions, nested mounts, MCREATE, rejection of copied/unproven FIDs | `port/tests/certified_export_parity.rs`: `namespace_blueprint_reconstructs_bind_device_and_union_under_mapped_user`, `namespace_blueprint_isolated_from_live_bind_unmount`, `namespace_blueprint_rejects_unproven_devmnt_and_never_reuses_fids`, `union_mcreate_and_union_traversal_order` | B2/B4 |
| FID-owned VFS, same-QID independence, duplicate fid, transactional cleanup, full create perm | `port/tests/certified_export_parity.rs`: `same_qid_fids_keep_independent_modes_formats_offsets_and_leases`, `duplicate_fid_and_failed_walk_create_remove_cleanup`, `create_uses_full_perm_and_child_scope_permissions`, `lease_conflicted_otrunc_leaves_bytes_unchanged`, `remove_orclose_never_double_removes` | B2/B3/B4 |
| Write/create/remove/wstat/directories/sync/stream/volatility offsets | `port/tests/certified_export_parity.rs`: `writable_file_create_write_append_truncate_rename_remove_and_sync_roundtrip`, `write_checks_offset_length_overflow_short_write_and_directory_refusal`, `wstat_parses_record_and_rejects_escape_root_rename_and_owner_denial`, `directory_reads_offsets_and_mutations`, `stream_permissions_offsets_resume_and_volatility_classes` | B2/B3/B4 |
| Exact permission mappings (STAT/EXEC/READ/WRITE/CREATE/REMOVE/WSTAT/STREAM/LEASE/SYNC) | `port/tests/certified_export_parity.rs`: `tstat_requires_stat_exec_open_requires_exec_only`, `sync_requires_write_and_fenced_sync_requires_current_lease_write`, `stream_requires_directional_permission_and_stream`, `special_paths_recheck_certified_before_effect`, plus `port/tests/exportfs_rbac_reclaim.rs` denials | B3/B4 |
| Rename cross-scope/descendant/other-connection atomic metadata + RenameGate | `port/tests/certified_export_parity.rs`: `rename_gate_blocks_ordinary_op_until_metadata_install`, `cross_connection_rename_updates_all_fid_paths_and_scopes`; `port/tests/exportfs_multi_client.rs`: `rename_between_restricted_scopes_and_descendants_updates_atomically` | B2/C1/C4 |
| Unified RBAC live successor/demotion/rollback/CRL/revocation | `port/tests/exportfs_multi_client.rs`: `successor_acl_and_quota_update_demotes_open_fids`, `successor_membership_or_effective_set_change_closes_session`, `successor_leaf_parent_uid_revocation_closes_affected_sessions`, `successor_rollback_stale_missing_mixed_publication_fails_closed`, `admitted_mutation_linearizes_at_revocation_point`, `policy_sequence_above_u32_supported` | C2/C4 |
| Shared lease/fencing/write-to-read downgrade/dirty/data | `port/tests/exportfs_multi_client.rs`: `two_clients_shared_exclusive_lease_conflicts_and_revocation`, `successor_write_removal_acknowledges_downgrade_or_fences_offender`, `crl_or_quota_only_successor_preserves_lease_generation`, `stateless_epoch_and_stale_generation_fence_fail`; `port/tests/aead_lease.rs`, `aead_exportfs.rs`, `reclaim_batch_test.rs` | C2/C4 |
| Aggregate domain quota, debt rebase, no reconnect reset, domain separation | `port/tests/exportfs_multi_client.rs`: `two_clients_and_two_exports_share_domain_aggregate_bps_iops_fid_meters`, `quota_debt_rebases_on_successor_and_survives_rebind`, `different_authority_tables_never_collide`, `deferred_pacing_cancel_commit_short_io_reconciles`; `port/tests/quota_enforcer.rs` | C2/C4 |
| Persistent 32-client listener, credentials, same-peer mounts, bad caller nonfatal, fatal close, status cleanup | `port/tests/exportfs_multi_client.rs`: `listener_admits_32_clients_and_backpressures_33rd`, `interleaved_clients_keep_independent_credentials_and_vfs`, `same_peer_independent_mounts_never_adopt_fids`, `one_bad_caller_does_not_stop_listener_and_fatal_closes_all`, `status_accept_mount_and_connection_rows_cleaned` | C1/C4 |
| Detached-session rebind, unique selector, expiry, wrong identity, open writes/streams/leases, old writer fencing, LIVE_SWAP reject | `port/tests/exportfs_multi_client.rs`: `rebind_adopts_unique_detached_session_with_open_writable_fids_and_streams`, `rebind_rejects_active_ambiguous_wrong_export_identity_peer_expired_selector`, `rebind_fences_old_writer_before_new_effect_and_preserves_debt_leases`, `detached_expiry_clunks_fids_and_releases_resources`, `live_swap_reclaim_remains_rejected`; `port/tests/aead_exportfs.rs`/`reclaim_batch_test.rs` | C1/C3/C4 |
| Telemetry none/mesh, owner policy, mutation refusal, no shadow, `/` & `/net` roots | `port/tests/mesh_stats_namespace.rs` + `certified_export_parity.rs`: `telemetry_none_never_shadows_real_net_mesh`, `telemetry_mesh_registers_owner_and_is_read_only_under_export_policy`, `telemetry_mutation_paths_refuse_and_no_synthetic_ctl` | B2/B4 |
| Mount writable path, errors, no client root selector, #M unchanged, retired export forms | `port/tests/aead_exportfs.rs`, `port/src/mesh.rs` tests (`ctl_rejects_removed_v2_verbs_and_fixed_seam_forms` updated for no-root), `certified_export_parity.rs`: `mount_writes_roundtrip_and_errors_propagate` | B1/C3/C4 |
| Rexec listener/listen 32 children/reaping/backpressure/watchdog/fd2 | `nettools/src/remote/listen.rs` tests: `listen_caps_32_children_reaps_and_backpressures`, `listen_call_watchdog_closes_blocked_handshake`, `listen_redirects_child_fd2_to_restricted_sink`; `nettools/tests/rexec_parity.rs`: `listen_17009_execs_rexec_and_fd2_never_reaches_network` | D3/E2/F4 |
| Rexec CLI attached/detached/lk/--/duplicates/legacy flags/server fields | `nettools/src/remote/exec/tests.rs`: `rx_cli_strict_parsing_and_claim_assertion`, `rexexec_server_strict_config_and_legacy_rejection`; `nettools/tests/rexec_parity.rs`: `rx_profile_client_and_rexec_server_reject_invalid_args_before_effect` | E1/E2 |
| Rexec transport/admission/identity/cpu_access/import-only/max fragments | `meshsession` tests (raw/segmented stream max 33/17/1/50, refusal, cancellation); `cpusrv` admission tests (`Service::Rexec`, cpu_access, wrong aname/user/uid, import-only denied); `nettools/tests/rexec_parity.rs`: `rexec_service_admission_and_mapped_identity_roundtrip`, `rexec_import_only_and_missing_group_denied` | D1/D2/E2 |
| Rexec records/stdin/stdout/stderr/exit/half-close/boundaries/malformed | `nettools/src/remote/exec/tests.rs`: `record_boundaries_and_malformed_records_reject`, `stdin_stdout_stderr_separation_exit_status_and_half_close`; `nettools/tests/rexec_parity.rs`: `real_protected_profile_command_io_and_exit_roundtrip`, `oversize_multi_cmd_invalid_utf8_early_eof_fail_without_exit` | E1/E2 |
| Rexec process isolation/newns/RFNOLEGACY/no capuse/concurrency/revocation/watchdog | `nettools/tests/rexec_parity.rs`: `rexec_runs_rc_under_mapped_user_with_nolegacy_and_zero_capuse`, `concurrent_commands_have_independent_children_and_status`, `live_revocation_terminates_exact_call_before_exit_and_no_cleartext_fd2`, `blocked_io_watchdog_cleans_incomplete_state`, `disconnect_before_after_cmd_never_replays`, `old_noise_static_key_mask_anonymous_rejected_without_spawn` | E1/E2/D3 |
| Dead code/manifest | `remote/ninep.rs` removal consumer audit; `cargo xtask test-9p`, `test-user`, `test`, `check`, `clippy` | E3/integrator |
| Deployment/manifests/provisioning/gates | `r9-nixcfg` security_mesh/options tests; `nixcfg-parity`; `gates/mesh/canonical-export-rexec-clients.sh`; new two-guest fixture; `bash gates/installer/validate-fixtures.sh` | F1–F4 |
| Docs/evidence | terminology/link/mermaid/self-test/publish-wiki temp; execution log appended; options regenerated only via generator | H/integrator |

### Results log

- WP-A: contract §9 and this section appended before any production edit.

### Wave 1–2 implementation and host evidence (interim, appended during execution)

- WP-B/C port parity landed: strict export grammar/root validation; `mesh/chan_vfs.rs` NamespaceBlueprint/mapped-user reconstruction/FID-aware ChanVfs + optional read-only telemetry; FID-aware `ExportVfs` hooks, full create perm, pre-effect leases/create reservations, exact RBAC/stream/sync checks, transactional cleanup; persistent 32-connection listener state, NamespaceIndex/RenameGate/AdmissionGate, successor Reloading/drain/demotion/closure, retained domain quota/lease registries, detached selector registry with `EXT_RESUME_SELECTOR` (bit 10, 32 bytes, TTL 300,000 ms, max 32) and selector-bearing adoption/plain reclaim; client selector capture/fence/reclaim/stream resume with exact rebind arity and mapped-user ownership; unproven DEV_MNT mounts fail closed; `LIVE_SWAP` remains rejected.
- WP-D/E rexec landed: meshsession generic stream handoff with max 33/17/1/50 fragments, cancellation/watchdog/close; cpusrv `Service::Rexec` aname `rexec`/`cpu_access` and public ByteSession/Guards handoff; nettools production strict CLI `rx`/`rexexec`, canonical records (6 kinds, 64 KiB), mapped-account checks/no capuse, newns/RFNOLEGACY/rc runner seam, per-call child cleanup, per-packet/idle guards, listener 32-child cap/reaping/backpressure/watchdog/fd2 sink; dead `remote/ninep.rs` removed after consumer audit; nettools lockfile updated for cpusrv/dev-deps.
- WP-F landed: disabled-by-default `services.rexec` Nix/schema/emit (`listen1 -t` correction in progress from security review), packaging/manifests stage nettools/cpusrv/factotum without secrets, meshsetup canonical cpusrv args + disabled rexec spec, fresh canonical loopback fixture/gate and two-guest QEMU gate driver; new option reference regenerated only via generator.
- Host suites run by orchestrator (all exit 0 unless noted):
  - `cargo test -p port --lib` — 721 passed, 2 ignored (after C1/C3 follow-ups; rerun pending after C4).
  - `cargo test -p port --test certified_export_parity --test mesh_stats_namespace --test exportfs_rbac_reclaim --test quota_enforcer --test aead_exportfs --test aead_lease --test reclaim_batch_test --test aead_tlv --test devmnt_test --test namespace_test --test aead_p6a_sharding` — 27, 6, 26, 7, 6, 11, 8, 31, 34, 15, 4 passed.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/meshsession/Cargo.toml` — 36 passed.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml` — 50 passed, 1 ignored (lib) + 5 role_inversion passed.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml` — 86 lib + 1 bin + 11 wifi passed, 1 ignored.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/nettools/Cargo.toml` — 163 lib + 1 main + 8 ipwire + 15 lifecycle + 3 ndb_dns + 26 rexec_parity + 4 streams passed (220 total).
  - `cargo test --manifest-path sys/src/libstd_r9/examples/meshsetup/Cargo.toml` — 6 lib + 1 cli + 9 provisioning passed.
  - `cargo test --manifest-path sys/src/lib/r9-identity-store/Cargo.toml --all-features` — 15 lib + 1 custodian passed.
  - `cargo test --manifest-path sys/src/lib/r9-identity-transport/Cargo.toml` — 7 passed; `sys/src/lib/r9-rbac` — 29 passed.
  - `cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml` — 175 lib + 32 desktop + 13 hardware + 7 options + 20 pkgs + 3 rbac + 1 roundtrip + 10 security_mesh passed.
  - `cargo test --manifest-path tools/nixcfg-parity/Cargo.toml` — 1 lib + 9 desktop_content + 6 options + 2 packaging + 7 parity + 3 rbac passed.
  - `cargo test --manifest-path tools/r9term/Cargo.toml --workspace` — 152 passed across crates.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml` — 31 lib + 13 activation + 17 cli + 15 factory_reset + 21 generation + 7 hooks + 8 installer_routing + 18 lb2 + 14 nvram + 11 packages + 28 supervisor passed.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml --lib` — 10 passed.
  - `cargo test -p ds --test idset64` — 8 passed; `cargo test -p crypto` — 127 passed including 2 doctests.
  - `cargo xtask std --arch x86-64 --program nettools` and `--arch aarch64 --program nettools` — passed (WP-E1 report; final cross-target matrix pending).
- New test targets registered by integrator in `xtask/src/test9p.rs`: `certified_export_parity` (and `exportfs_multi_client` pending C4 completion).
- Skipped/unrun remain: QEMU two-guest gate (`boot-r9-canonical-export-rexec-x64`), all prior QEMU CPU/discovery/telemetry/two-VM gates, native minimega, physical hardware. No claim is made for these until real logs exist.
- Documentation swarm and independent WP-G reviews are in progress; security review findings are being fixed before final closure.

### Final full-parity follow-ups, no-secret audit, and verification (appended 2026-12-28)

- Security-review follow-ups (H1–H4):
  - H1: certified export listener and canonical protected client now negotiate `FEAT_BURST_FENCED_WRITES` (optional, required=0), and the server enforces live lease state on ordinary `Tread`/`Twrite` via `check_open_lease` even without the extension; certified fence records use the server-owned client identity (client-side zero accepted only in certified scope and revalidated against the authoritative hub). Ordinary post-open write/read revocation is covered by `ordinary_read_write_rechecks_live_lease_without_feature_negotiation`.
  - H2: successor validation rechecks credentials/CRLs against the exact staged `PublicationSnapshot` rather than the old snapshot; deferred paced requests cancel/roll back at `Reloading`; active write-to-read downgrade is split into prepare/finalize phases so callbacks are emitted through the connection sink while the session holder is restored and an ack-only `Reloading` admission path lets the connection worker process `RleaseAck`; bounded timeout still fences only the silent writer; unreachable detached sessions fence on timeout.
  - H3: rename clears cached authorization for renamed/descendant/alias FIDs instead of restoring old-scope permissions, notifies all updated FIDs/sessions, and ordinary dispatched operations acquire the shared `RenameGate` side while renames acquire exclusive.
  - H4: `Tcreate` rejects already-open FIDs, commits FID-transforming parent state only on success, restores the parent FID state and removes the child on lease/open failure, and the already-open/idempotent open path no longer swallows a mismatched-open error.
  - H5: unproven Remote9p/DEV_MNT blueprint entries remain explicit fail-closed rejection; real storage-backed writable arbitrary-root/lease evidence remains limited to host kernel-VFS/devroot/mock backends because the QEMU two-guest venue is unrun.
- No-secret/no-compat audit fixes:
  - Runtime-generated meshsetup passwords replace fixed gate-only passwords in `nix/launch/r9-vm.sh` and `nix/gates/*`; extra node client key slots are generated at run time through the canonical fixture helper `mesh-keys` subcommand (random 32-byte X25519/Ed25519 seeds and matching public keys) rather than fixed seeds; gate UART feed transfer uses consctl `rawon`/`rawoff` so private feed lines are not echoed into captures; `nix/launch/image.nix` no longer embeds `defaultSigningSeed`; low test typo corrected (`/bin/rexec` -> `/bin/rexexec`); stale wave-1b coverage doc marked historical; edited shell/Nix syntax checks pass.
  - Pre-existing stale historical x86_64 CPU-session QEMU fixtures (`gates/nix/smoke-x64-cpu-node.nix`, `gates/nix/cpu-session-x64-a-node.nix`, old scripts) still contain old cpusrv argument forms; they are not used by the new canonical loopback/two-guest gates and were not run; canonical guest venue remains unrun.
- Final host/doc evidence (all commands exit 0 unless noted):
  - `bash gates/mesh/canonical-export-rexec-clients.sh` -> `ALL STAGES PASS` (`mesh::certified` 19, `certified_export_parity` 28, `exportfs_multi_client` 28, meshsession stream 9, nettools listen 15, nettools exec 8, `rexec_parity` 26, cpusrv admission 25).
  - `cargo test -p port --lib --test certified_export_parity --test exportfs_multi_client --test exportfs_rbac_reclaim --test mesh_stats_namespace --test quota_enforcer --test aead_exportfs --test aead_lease --test reclaim_batch_test --test aead_tlv --test devmnt_test --test namespace_test --test aead_p6a_sharding` -> lib 723 passed/2 ignored; 28, 28, 26, 6, 7, 6, 11, 8, 31, 34, 15, 4 passed.
  - Fixed stale host test harnesses: `aead_wire` 21, `aead_fid` 35, `aead_pager_test` 7, `semantics_smp2` 1 passed; `cargo xtask test-9p` exit 0 across all 86 legs (default + soft-backend twins).
  - `nettools` 227 passed (164 lib, 1 main, 8 ipwire, 15 lifecycle, 3 ndb_dns, 26 rexec_parity, 6 rexec_security, 4 streams); `meshsession` 36; `cpusrv` 51 (1 ignored)+5; `factotum` 86+1+11 (1 ignored); `meshsetup` 6+1+9; `identity-store` 15+1; `identity-transport` 7; `rbac` 29; `nixcfg` 175+32+13+7+20+3+1+10; `nixcfg-parity` 1+9+6+2+7+3; `r9term` 152; `r9-rebuild` 31+13+17+15+22+7+8+18+14+11+28; `inst --lib` 10; `ds --test idset64` 8; `crypto` 127 including 2 doctests.
  - Cross-target builds: all 12 `cargo xtask std` combinations (aarch64/x86-64 x nettools/cpusrv/factotum/meshsetup/is4live/exportfs) exit 0.
  - `cargo xtask check` exit 0; `cargo xtask clippy` exit 0 (warnings only).
  - Docs: terminology 78 files clean + self-test + 2 unit tests; links 76 canonical pages; mermaid 168 diagrams; publish-wiki temp destination 77 pages; installer validate-fixtures PASS; all edited shell `bash -n`, all Nix files `nix-instantiate --parse`; `git diff --check` clean.
  - `cargo xtask test-user` exited 1 on the 1-second per-core timing guard under parallel host load (`discover` 1.37s, `enrollsrv` 1.25s, `inst` 3.27s); test bodies passed; not counted as passing.
- Skipped/unrun remain: QEMU two-guest canonical export/rexec gate (`nix run .#boot-r9-canonical-export-rexec-x64`), all prior QEMU CPU/discovery/telemetry/two-VM/migration gates, native minimega, physical hardware. No claim is made for them.
- Owner review of the full-parity implementation and evidence remains pending; no commit, push, reset, or wiki publication was performed.

- Final workspace run: `cargo xtask test` exited 0 on 2026-12-28, covering the port/drivers/crypto/ds/venti/fossil/xtask legs, all 86 `test-9p` default+soft-backend legs, and the `test-user` pure-core/shell leg (isolated `test-user` runs under parallel load had hit the per-core 1-second timing guard; the final unloaded run passed).
