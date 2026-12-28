# WP0 File Inventory and Parallel-Wave Conflict Map

Audit date: 2026-12-28  
Baseline commit: `6e8fe628fb0417704bebccdf46eb5da057343e1c`  
Worktree: `/Users/neilskinner/code/r9-wt-canonical` (branch `feat/canonical-mesh-rbac`)  
Method: read-only `find`/`rg` over the worktree, excluding `target/` and `**/target/`; historical
`.planning/` material was excluded from source scans unless noted.

**Concurrency note:** the worktree was clean except untracked `.planning/` files at audit start.
During the audit, parallel WP0 work created `.planning/wp0/{beacon,names,parity,rbac,sizes,storage}.md`
and `.planning/CANONICAL-MESH-RBAC-CONTRACT.md`, and modified 18 files under `crypto/src`,
`crypto/tests`, `ds/`, and `ds/IDSET64.md`. Those changes were not made by this audit. File
existence below reflects the tree as audited; baseline/commit evidence should be re-run at the
intended baseline if strict attribution is needed.

## 1. Verified file inventory

### 1.1 Missing, renamed, or special cases

| Named in plan | Status |
|---|---|
| `.planning/CANONICAL-MESH-RBAC-CONTRACT.md` | Missing at audit start; **created concurrently during audit** (present now). WP0 deliverable, not baseline source. |
| `inst/src/discovery.rs` | Absent, as the plan states. Discovery CLI pseudocode is only in `docs/r9-inst-cmd-design.md`; do not report it as migrated code. |
| `sys/src/libstd_r9/examples/enroll/` including the current `v2` subcrate | Present; subcrate is `sys/src/libstd_r9/examples/enroll/v2/` with package name `r9-enroll-v2` (`enroll/v2/Cargo.toml`). There is no top-level `enrollv2` directory. |
| Android enrollment/profile Kotlin code | Present at `tools/r9term/android-app/app/src/main/kotlin/io/r9/term/`: `EnrollmentCoordinator.kt`, `QrEnrollmentScreen.kt`, `MainActivity.kt` (plus `KeystoreFactotum.kt`, `NativeBridge.kt`, `R9SessionService.kt`, etc.). |
| `gates/mesh/discovery-*` | Expands to `gates/mesh/discovery-a.tail` and `gates/mesh/discovery-b.tail`. |
| `gates/mesh/is4-*` | Expands to `gates/mesh/is4-clients.sh`, `gates/mesh/is4-live-a64.sh`, `gates/mesh/is4-live.expect`. |
| `gates/mesh/rbac-telemetry*.nix` | Expands to `gates/mesh/rbac-telemetry.nix` and `gates/mesh/rbac-telemetry-v2.nix`. |
| `sys/src/libstd_r9/examples/domctl/src/rbac_*.rs` | Expands to `rbac_cmd.rs`, `rbac_compile.rs`, `rbac_cst.rs`, `rbac_wire.rs`. |
| `crypto/tests/identity*` | Expands to `crypto/tests/identity.rs`, `identity_directory.rs`, `identity_envelopes.rs`, and `identity_envelopes/{revocation.rs,v2.rs}`. |
| `sys/src/lib/r9-rbac/src/membership*` | Expands to `membership.rs`, `membership/wire.rs`, `membership/writer.rs`, `membership/writer/tests.rs`. |
| `port/src/exportfs*` | Expands to `exportfs.rs`, `exportfs/{certified.rs,segments.rs}`. |
| `port/src/mesh*` | Expands to `mesh.rs`, `mesh/certified.rs`, `mesh_route.rs`, `mesh_stats.rs`. |
| `port/src/aead_loop/` | Present with `aead_loop.rs` and `aead_loop/{batching.rs,batching/sparse.rs,certified.rs,ingress_tests.rs}`. |
| `sys/src/libstd_r9/examples/factotum/src/proto/noise_ik*` | Expands to `noise_ik.rs`, `noise_ik_v2.rs`, `noise_ik_v2/{resident.rs,tests.rs}`. |
| `sys/src/libstd_r9/examples/factotum/src/vault*` | Expands to `vault.rs`, `vault/v2.rs`, `vault/v2/{provision.rs,tests.rs}`. |
| `sys/src/libstd_r9/examples/factotum/src/lib.rs` beacon tests | Present at `sys/src/libstd_r9/examples/factotum/src/lib.rs` (tests around lines 941, 1093). |
| `sys/src/libstd_r9/examples/migctl/tests/drain.rs` | Present (the plan lists `tests/drain.rs` relative to `migctl`). |
| `sys/src/libstd_r9/examples/r9-rebuild/src/{generation,bootstrap}.rs` | Both present. |
| `docs/experiments/minimega/suites/{...}.md` | All nine named files present. |
| `docs/reference/{decisions,status-and-roadmap,source-map}.md` | All present. |
| `xtask/fixtures/desktop/mesh/{glenda.vault,login.keys,revoked.roar,users,users.sig}` | All present; binary magics are old (`R9VAULT`, `R9CR`, `R9US`) — see §5.3. |
| `tools/publish-wiki.py::canonical_files()` | Present; selects 77 pages (76 hand-written + generated `r9-nix-options-reference.md`), matching the plan's 76+generated count. |
| New WP7 terminology checker | Not yet present (expected WP7 work); `.github/workflows/publish-wiki.yml` currently runs only `check-docs-links.py` and `check-mermaid.py`. |

### 1.2 Explicit paths named in the plan — verified present

All of the following were confirmed with `test -e` / `find` unless marked above:

**Planning / inputs**
- `.planning/CANONICAL-MESH-RBAC-EXECUTION.md`
- `.planning/desktop-milestone/IDENTITY-WIRE.md`
- `.planning/desktop-milestone/RASPI4B-GUIDED-MESH-PROVISIONING-PLAN.md`
- `.planning/CANONICAL-MESH-RBAC-CONTRACT.md` (concurrently created; see §1.1)

**WP1**
- `ds/src/roaring/idset64/wire.rs`, `ds/IDSET64.md`, `ds/vectors/idset64.rs`
- `crypto/src/identity.rs`, `crypto/src/identity/{credential,directory,revocation,login}.rs`
- `crypto/src/cert.rs`, `crypto/src/noise_ik.rs`
- `crypto/tests/identity*`, `crypto/tests/idset64_vectors.rs`, `crypto/tests/identity_directory.rs`, `crypto/tests/identity_envelopes.rs`, `crypto/tests/identity_envelopes/{revocation,v2}.rs`

**WP2**
- `sys/src/lib/r9-issuer/`, `sys/src/lib/r9-identity-store/`
- `sys/src/libstd_r9/examples/{domctl,enroll,enrollsrv,meshsetup,crlsync}/`
- `sys/src/libstd_r9/examples/enroll/v2/` (`r9-enroll-v2`)
- `sys/src/libstd_r9/examples/factotum/src/vault*`
- `tools/r9term/crates/{r9term-proto,r9term-desktop,r9term-android-ffi}/`
- `tools/r9term/crates/r9term-proto/src/qr_enroll.rs`
- `tools/r9term/crates/r9term-proto/tests/enrollment_v2.rs`
- Android `EnrollmentCoordinator.kt`, `QrEnrollmentScreen.kt`, `MainActivity.kt`
- Nix guided/image files are not individually named by path in the plan; discovered set is listed in §2 WP2.

**WP3**
- `sys/src/lib/r9-rbac/src/{lib.rs,quota.rs,membership.rs}`, `sys/src/lib/r9-rbac/src/membership/**`, `sys/src/lib/r9-rbac/tests/{membership.rs,quota.rs}`
- `sys/src/libstd_r9/examples/domctl/src/rbac_*.rs`
- `port/src/{exportfs.rs,mesh.rs,quota_enforcer.rs,forward.rs,reclaim_batch.rs}`
- `fossil/src/rbac.rs`
- `sys/src/lib/r9-roads/src/lib.rs`
- `sys/src/libstd_r9/examples/{fossilsrv,chat-rs}/`
- `tools/perm-suites/`
- `sys/src/lib/r9-nixcfg/src/rbac_quota.rs`, `sys/src/lib/r9-nixcfg/src/schema/{mod.rs,security_mesh.rs}`, `sys/src/lib/r9-nixcfg/src/emit.rs`
- `gates/nixcfg/fixtures/valid-mesh-rbac-quotas.nix`, `gates/nixcfg/fixtures/valid-sec-roads-mig.nix`, `gates/mesh/rbac-telemetry*.nix`
- `tools/nixcfg-parity/`

**WP4**
- `crypto/src/noise_ik.rs`, `crypto/src/noise_ik/v2.rs`
- `sys/src/lib/r9-identity-transport/src/segments.rs`, `tests/framing.rs`
- `sys/src/libstd_r9/examples/factotum/src/proto/noise_ik*`, `src/rpc.rs`, `src/fs.rs`, `src/proto/noise_ik_v2/resident.rs`
- `sys/src/libstd_r9/examples/{meshsession,cpusrv}/`
- `port/src/{devmnt.rs,devproc.rs,migration_wire.rs,proc_mig.rs,mesh*,aead_loop*,exportfs*,forward.rs}`
- `sys/src/libstd_r9/examples/factotum/src/migration.rs`
- `port/tests/proc_snap_wire_v2_test.rs`, `port/tests/proc_mig_test.rs`

**WP5**
- `sys/src/libstd_r9/examples/beacon/src/{lib.rs,main.rs}`
- `sys/src/libstd_r9/examples/discover/src/{lib.rs,main.rs}`
- `sys/src/libstd_r9/examples/factotum/src/proto/{mesh_beacon.rs,mod.rs}`, beacon tests in `src/lib.rs`
- `sys/src/libstd_r9/examples/migctl/src/discovery.rs`, `tests/drain.rs`
- `sys/src/libstd_r9/examples/rio/src/vdesk.rs`
- `nix/modules/r9/{network-time.nix,boot-storage.nix}`
- `xtask/manifests/{arm64,amd64}/`
- `gates/mesh/discovery-{a,b}.tail`, `gates/mesh/two-vm-discovery.expect`, `nix/gates/mesh-discovery-{a64,x64}.sh`
- `docs/r9-mesh-service-discovery.md`, `docs/r9-inst-cmd-design.md`
- `sys/src/libstd_r9/examples/is4live/` (present; ties to is4 gates)

**WP6**
- `nix/modules/r9/{programs-users.nix,boot-storage.nix,security-mesh.nix}`
- `sys/src/libstd_r9/examples/r9-rebuild/src/{generation,bootstrap}.rs`
- `sys/src/libstd_r9/examples/inst/src/wizard.rs`
- `xtask/fixtures/desktop/mesh/{glenda.vault,login.keys,revoked.roar,users,users.sig}`
- `tools/nixcfg-parity/`, `sys/src/lib/r9-nixcfg/`, `sys/src/libstd_r9/examples/is4live/`

**WP7**
- `docs/mesh/{identity-and-credential-formats,discovery-and-enrollment,domains-and-domctl,cpu-service,rbac-and-quotas,roads,telemetry-and-meshviz}.md`
- `docs/protocols/9p2000-aead.md`
- `docs/desktop/applications-and-terminal.md`
- `docs/storage/fossil-and-venti.md`
- `docs/architecture/{data-structures,live-process-migration,security}.md`
- `docs/experiments/minimega/suites/discovery.md` and the eight other named suite pages
- `docs/reference/{decisions,glossary,status-and-roadmap,source-map}.md`
- `docs/development/{documentation,testing-and-ci}.md`
- `docs/userland/rc.md`
- `docs/history/events/{aead-resilience,appearance-ornaments,declarative-desktop-launch,distributed-mesh,early-smp-memory,identity-enrollment-migration,libstd-elf64-factotum,memory-reclaim,mesh-telemetry,minimega-experiments,modern-shell-desktop,physical-hardware,smp-scale-out,storage-engine-root}.md`
- `docs/history/timeline.md`
- `ds/IDSET64.md`
- `HowItWorks.md`
- `tools/publish-wiki.py`, `tools/check-docs-links.py`, `tools/check-mermaid.py`, `.github/workflows/publish-wiki.yml`

**WP8 commands/fixtures**
- All manifests used by the host suites exist (`ds`, `crypto`, `r9-issuer`, `r9-identity-store`, `r9-identity-transport`, `r9-rbac`, beacon/discover/factotum/meshsession/cpusrv/enroll/enrollsrv/domctl/meshsetup/crlsync, `tools/r9term`, `r9-nixcfg`, `tools/nixcfg-parity`).
- `fossil/tests/rbac.rs`, `port/tests/{exportfs_rbac_reclaim.rs,proc_snap_wire_v2_test.rs,proc_mig_test.rs}` exist.
- Programs named for cross-target builds all have example crates: `beacon`, `discover`, `domctl`, `enroll`, `enrollsrv`, `factotum`, `meshsetup`, `cpusrv`, `exportfs`, `crlsync`, `migd`, `migctl`, `is4live`.
- Flake app names for the listed live gates exist in `flake.nix` (`boot-r9-mesh-{discovery,two-vm,telemetry}-{a64,x64}`); scripts exist under `nix/gates/`.

---

## 2. Per-WP exact file groups and shared-file hotspots

### WP1 — identity set / credential / directory / revocation / login

**Plan-owned groups**
- `ds/src/roaring/idset64/wire.rs`, `ds/IDSET64.md`, `ds/vectors/idset64.rs`, `ds/src/roaring/idset64.rs`, `ds/tests/idset64.rs`
- `crypto/src/identity.rs`, `crypto/src/identity/{credential,directory,revocation,login}.rs`
- `crypto/src/{cert.rs,noise_ik.rs}` (helper extraction/legacy retirement seam)
- `crypto/tests/{identity.rs,identity_directory.rs,identity_envelopes.rs,identity_envelopes/revocation.rs,identity_envelopes/v2.rs,idset64_vectors.rs}`
- `crypto/src/{key.rs,mac.rs}` (shared primitives used by concurrent edits; WP1 helper ownership)

**Discovered additions / ripple**
- Legacy modules not named in WP1 but containing old formats: `crypto/src/crl.rs`, `crypto/src/userdir.rs`, plus legacy tests `crypto/tests/{cert.rs,cert_chain.rs,crl.rs}`. Decide WP1 or WP6 disposition explicitly.
- `sys/src/lib/r9-identity-transport/tests/framing.rs` pins `R9GRANT2` and `R9CRED02` (`Done` bytes); changing credential/set sizes in WP1 will invalidate this target before WP4. WP1 needs a compile/test ripple decision (update fixture now or coordinate with WP4).
- Every crate consuming `crypto::identity::*` or legacy `crypto::cert`/`noise_ik` is a compile ripple for WP1: `port`, `fossil`, `r9-roads`, `r9-rbac`, `r9-issuer`, `r9-identity-store`, `r9-identity-transport`, `roadssrv`, `factotum`, `meshsession`, `cpusrv`, `domctl`, `enroll`, `enrollsrv`, `crlsync`, `beacon`, `discover`, `meshsetup`, `migctl`, `r9-rebuild`, `inst`, `tools/perm-suites`, `tools/nixcfg-parity`, `tools/r9term`.

**Hotspots**
- `ds/vectors/idset64.rs` + `crypto/tests/idset64_vectors.rs` + `crypto/tests/identity_envelopes*` are generated/dependent vectors; regenerate in dependency order after the set magic change.
- `crypto/src/noise_ik.rs` and `crypto/src/cert.rs` are shared with WP4 (WP1 extracts helpers; WP4 promotes/changes noise). Do not delete helpers needed by WP4.
- `ds/IDSET64.md` is shared with WP7 documentation; assign technical update to WP1.

### WP2 — issuer / persisted state / enrollment / clients

**Plan-owned groups**
- `sys/src/lib/r9-issuer/` (`Cargo.toml`, `Cargo.lock`, `README.md`, `src/lib.rs`, `src/storage.rs`, `tests/lifecycle.rs`)
- `sys/src/lib/r9-identity-store/` (`src/{lib.rs,current.rs,storage.rs,witness.rs,bin/witness.rs,tests.rs}`, `tests/custodian.rs`)
- `sys/src/libstd_r9/examples/domctl/`:
  - enrollment/QR: `src/{invite.rs,invite_v2.rs,issue_v2.rs,qr_iso18004.rs,render_draw.rs,render_utf8.rs}`, `tests/qr_draw_e2e.rs`
  - shared glue: `Cargo.toml`, `Cargo.lock`, `src/lib.rs`, `src/main.rs`
- `sys/src/libstd_r9/examples/enroll/` (`src/{lib.rs,main.rs,pop.rs,provision_v2.rs,tests.rs}`, `tests/offline_v2.rs`, `v2/Cargo.toml`, `v2/src/lib.rs`)
- `sys/src/libstd_r9/examples/enrollsrv/` (`src/{cert_signer.rs,crl.rs,issue_v2.rs,issue_v2/durable.rs,issue_v2/durable/delivery.rs,lib.rs,main.rs,namespace.rs,pop_tracker.rs,service.rs,ticket_store.rs,wire_bundle.rs}`, `tests/issue_v2.rs`)
- `sys/src/libstd_r9/examples/factotum/src/vault.rs`, `src/vault/v2.rs`, `src/vault/v2/{provision.rs,tests.rs}`
- `sys/src/libstd_r9/examples/meshsetup/` (`src/{cpusrv.rs,fsutil.rs,lib.rs,main.rs,net.rs,provision.rs,runtime.rs,state.rs}`, `tests/{cli.rs,common/mod.rs,provisioning.rs}`)
- `sys/src/libstd_r9/examples/crlsync/` (`src/{lib.rs,main.rs,tests.rs}`)
- `tools/r9term/crates/r9term-proto/` (`src/{lib.rs,compound.rs,handshake.rs,mux.rs,qr_enroll.rs,enrollment_v2.rs,enrollment_v2/qr.rs}`, `tests/enrollment_v2.rs`)
- `tools/r9term/crates/r9term-desktop/` (`src/{lib.rs,main.rs,cli.rs,enroll.rs,profile.rs,session.rs,keys.rs,host.rs,surface.rs,demo.rs}`, `tests/{enrolled.rs,enrolled_cpusrv.rs}`, `README.md`)
- `tools/r9term/crates/r9term-android-ffi/` (`src/{lib.rs,enroll.rs,session.rs,qr_decode.rs,jni_bridge.rs,...}`)
- `tools/r9term/android-app/app/src/main/kotlin/io/r9/term/{EnrollmentCoordinator.kt,QrEnrollmentScreen.kt,MainActivity.kt,KeystoreFactotum.kt,NativeBridge.kt,R9SessionService.kt,...}`

**Discovered additions / guided-active-work conflict set**
- `sys/src/libstd_r9/examples/roadssrv/` (`src/{types.rs,signing.rs,pop_registry.rs,vfs.rs,crl_publisher.rs,...}`): emits legacy `R9EB1` enrollment bundles, `R9POP01` proof, `MeshCert`/CRL signatures. **Not named in WP2 main areas but couples directly to WP2 enrollment/PoP and WP3 identity.** Assign explicitly (suggest WP2 for producer side; WP3 for verifier only if it consumes).
- `sys/src/libstd_r9/examples/r9-rebuild/src/bootstrap.rs` contains a copy of `r9enroll://v1/` parser, `R9QR1`, `R9EB1`, legacy `MeshCert`; `r9-rebuild/tests/{lb2.rs,factory_reset.rs}`.
- `sys/src/libstd_r9/examples/inst/src/lib.rs` and `src/wizard.rs`: guided installer fields, `r9enroll`/legacy identity pieces, `users.sig`.
- `nix/launch/`/`nix/launch/image.nix`, `nix/pkgs/r9pkgs.nix`, `nix/profiles/raspi4b.nix`, `nix/modules/r9/{security-mesh.nix,node-options.nix}`: guided provisioning/image options.
- `gates/nixcfg/fixtures/{valid-dmz-enroll.nix,invalid-token-file.nix,fleet-acme/enroll01.nix}`; `gates/nix/r9pkgs-switch/join.r9join` (literal legacy `r9enroll://v1/` token fixture); `gates/nix/r9pkgs-switch-*.nix`.
- `xtask/fixtures/installer/{acceptance-checklist.tsv,negative-matrix.tsv}`, `gates/installer/validate-fixtures.sh`, `docs/installer/{acceptance,mesh-enrollment-and-r9term,networking-and-remote-packages}.md`: active guided-work expectations (`profile-v2`, `r9enroll`, etc.).
- `sys/src/libstd_r9/examples/fbcons/src/lib.rs`, `factotum/src/{getkey.rs,login.rs,login/tests.rs}` reference desktop vault/login fixture conventions; `xtask/fixtures/desktop/mesh/*`.

**Hotspots**
- `domctl/Cargo.toml`, `domctl/src/lib.rs`, `domctl/src/main.rs` shared with WP3 (enrollment commands + RBAC commands).
- `nix/modules/r9/{security-mesh.nix,node-options.nix}`, `sys/src/lib/r9-nixcfg/src/{emit.rs,schema/mod.rs,schema/security_mesh.rs}` shared with WP3 (RBAC/quota fields) and WP6 (selector removal).
- `sys/src/libstd_r9/examples/factotum/src/{lib.rs,fs.rs,rpc.rs,proto/mod.rs}` shared with WP4/WP5.
- `tools/r9term/Cargo.toml`, `tools/r9term/Cargo.lock`, `r9term-proto`, `r9term-desktop`, `r9term-android-ffi` shared with WP4 (terminal/session consumers).
- `gates/nix/r9pkgs-switch/join.r9join` is a real current join-token fixture; regenerate rather than hand-edit.
- Active guided plan is implemented (per its header) in `meshsetup`, `r9term-desktop`, `nix/profiles`, `xtask` fixtures, installer docs/gates; reconcile before deleting legacy enrollment.

### WP3 — unified full-width RBAC

**Plan-owned groups**
- `sys/src/lib/r9-rbac/` (`Cargo.toml`, `Cargo.lock`, `src/{lib.rs,quota.rs,membership.rs,membership/wire.rs,membership/writer.rs,membership/writer/tests.rs}`, `tests/{membership.rs,quota.rs}`)
- `sys/src/libstd_r9/examples/domctl/src/rbac_*.rs`, `tests/{rbac_domctl_gates.rs,rbac_membership.rs}`
- `port/src/{exportfs.rs,mesh.rs,quota_enforcer.rs,forward.rs,reclaim_batch.rs}`, `port/src/exportfs/{certified.rs,segments.rs}`, `port/src/mesh/certified.rs`, `port/tests/{exportfs_rbac_reclaim.rs,audit_t2a_exportfs.rs}`
- `fossil/src/rbac.rs`, `fossil/src/fs.rs`, `fossil/tests/rbac.rs`
- `sys/src/lib/r9-roads/src/lib.rs`, `Cargo.toml`, `Cargo.lock`
- `sys/src/libstd_r9/examples/fossilsrv/` (`src/{lib.rs,main.rs,handler.rs,policy.rs,filedev.rs}`, `tests/{handler.rs,cli.rs}`)
- `sys/src/libstd_r9/examples/chat-rs/` (`src/{lib.rs,srv.rs,client.rs,model.rs,ui.rs,main.rs}`, `tests/*`)
- `tools/perm-suites/` (`src/{lib.rs,fixture.rs}`, `tests/*`, `README.md`, `Cargo.lock`)
- `sys/src/lib/r9-nixcfg/src/rbac_quota.rs` + related `src/{emit.rs,schema/mod.rs,schema/security_mesh.rs,schema/programs_users.rs}`, tests including `tests/support/options_audit.rs`
- `tools/nixcfg-parity/` (`src/*`, `tests/*`, `Cargo.lock`)
- `gates/nixcfg/fixtures/valid-mesh-rbac-quotas.nix`, `gates/nixcfg/fixtures/valid-sec-roads-mig.nix` (RBAC fields only), `gates/nixcfg/parity-fixtures.nix`, `gates/mesh/rbac-telemetry*.nix`
- `nix/modules/r9/{security-mesh.nix,node-options.nix,programs-users.nix}` RBAC/quota sections

**Discovered additions / ripple**
- `port/src/mesh/certified.rs`, `port/src/principal.rs`, `port/tests/aead_exportfs.rs` mention legacy certificate/CRL/grant or RBAC names; classify with WP3/WP4.
- `tools/perm-suites/src/fixture.rs`/`README.md` encode `R9-ROADS-01` and legacy RBAC fixtures.
- `sys/src/libstd_r9/examples/roadssrv/` has RBAC/CRL/identity coupling if policy/credential consumers change.
- `sys/src/libstd_r9/examples/inst/src/wizard.rs` and `r9-rebuild` config group/mask fields belong to WP6 boundary; WP3 output schema must match their full-width changes.

**Hotspots**
- **Constants duplication:** `R9RBAC02`, `R9QE0001`, `R9GROUP1` and labels are split across `r9-rbac/src/quota.rs` (`RBAC_MAGIC_V2`, `QUOTA_EXT_MAGIC`), `membership/wire.rs` (`LABEL`, header check), `membership.rs`, and `r9-rbac/src/lib.rs` (`RBAC_MAGIC`, header/body domains). WP0 must name one owner; WP3 must not duplicate in `domctl`/`nixcfg`/`port`.
- Shared with WP2: `domctl/{Cargo.toml,src/lib.rs,src/main.rs}`, `r9-nixcfg/{src/emit.rs,src/schema/security_mesh.rs}`, `nix/modules/r9/{security-mesh.nix,node-options.nix}`, `gates/nixcfg/fixtures/valid-sec-roads-mig.nix`.
- Shared with WP4: `port/src/{mesh.rs,exportfs.rs,forward.rs,reclaim_batch.rs}`, `port/src/mesh/certified.rs`, `port/src/exportfs/*`, `port/src/devmnt.rs` (CapGrant), `fossil/src/fs.rs`.
- Shared with WP6: `r9-nixcfg/src/{emit.rs,schema/security_mesh.rs}`, Nix modules, `gates/nixcfg/fixtures/*`, `gates/mesh/rbac-telemetry*.nix`, `tools/nixcfg-parity` fixture expectations.
- `r9-roads` currently imports legacy `crypto::cert::{MeshCert, RoaringSet, SignedCrlHeader, ...}` and `allowed_groups64_ceiling`; WP3 must consume WP1 canonical identity types, not keep legacy shims.

### WP4 — canonical Noise / grants / segmented transport / Factotum / mount-export

**Plan-owned groups**
- `crypto/src/noise_ik.rs`, `crypto/src/noise_ik/v2.rs`, `crypto/src/noise_ik/v2/tests.rs`, `crypto/tests/noise_ik.rs`, `crypto/tests/session.rs`
- `sys/src/lib/r9-identity-transport/` (`Cargo.toml`, `Cargo.lock`, `src/{lib.rs,segments.rs}`, `tests/framing.rs`)
- `sys/src/libstd_r9/examples/factotum/src/proto/{noise_ik.rs,noise_ik_v2.rs,noise_ik_v2/resident.rs,noise_ik_v2/tests.rs}`, `src/{rpc.rs,fs.rs,lib.rs,migration.rs,main.rs,supervise.rs,meshkey.rs,meshkey_tests.rs,crlview.rs,login.rs,login/tests.rs,wire.rs}`, `src/noise_ik_tests/chain.rs`, `Cargo.toml`, `Cargo.lock`
- `sys/src/libstd_r9/examples/meshsession/` (`src/{lib.rs,raw.rs,sealed.rs,segmented.rs,segmented/auth.rs,segmented/raw.rs,segmented/terminal.rs,segmented/tests.rs,crl.rs,crl_tests.rs,factotum.rs,ninep.rs,peers.rs,tests.rs}`)
- `sys/src/libstd_r9/examples/cpusrv/` (`src/{lib.rs,main.rs,admission.rs,admission/*,certified.rs,client.rs,cpu_handler.rs,cpu_vfs.rs,e2e.rs,e2e/*,gen1_bridge.rs,import.rs,namespace_spawn.rs,notefs.rs,pump.rs,sealed_session.rs,session.rs,session_spec.rs}`, `tests/role_inversion.rs`)
- `port/src/{devmnt.rs,migration_wire.rs,proc_mig.rs,devproc.rs,mesh.rs,mesh/*,mesh_route.rs,mesh_stats.rs,aead_loop.rs,aead_loop/*,exportfs.rs,exportfs/*,forward.rs,principal.rs}`, `port/tests/{proc_snap_wire_v2_test.rs,proc_mig_test.rs,aead_*,.exportfs...}` (filtered relevant files)
- Terminal/session clients: `tools/r9term/crates/r9term-proto/src/{lib.rs,handshake.rs,mux.rs,compound.rs}`, `r9term-desktop/src/{session.rs,host.rs,keys.rs,cli.rs,enroll.rs,profile.rs}`, `r9term-android-ffi/src/{session.rs,jni_bridge.rs,enroll.rs,...}`, `tools/r9term/crates/r9term-vfs/src/server.rs`, `tools/r9term/Cargo.toml`, `Cargo.lock`
- `sys/src/libstd_r9/examples/nettools/src/remote/exec.rs`, `tests.rs` (remote client `factotum -2`/profile consumers)
- `sys/src/libstd_r9/examples/is4live/src/{main.rs,deploy.rs,deploy/sessions.rs,provision.rs}` and `gates/mesh/is4-*` invoke old `factotum -2` and `login-v3`

**Discovered additions / hypotheses**
- `port/src/mesh_stats.rs` contains independent R9MS/R9CS0001/R9CF0001 telemetry; do not sweep into mesh identifiers.
- `port/src/proc_mig.rs` uses `R9SEGS01`/`R9PEXT01`; `migration_wire.rs` uses `R9DIRTY1/R9PSNAP1/R9GPUST1/R9VENUS1/R9VMSNP1/R9TRCLM1/R9RRCLM1` and `MIG_WIRE_VERSION`; plan/contract scopes only identity-bearing snapshot selection/envelope.
- `tools/r9term/crates/r9term-proto/src/handshake.rs` has `R9CPU1` constant (independent CPU namespace).
- `sys/src/libstd_r9/examples/factotum/src/login.rs`/`vault`/`login-v3` interplay with WP2/WP5 (`mesh_beacon_sign` falls back to `!priv`; test comments around lines 1593-1620).

**Hotspots**
- `crypto/src/{noise_ik.rs,cert.rs}` shared with WP1 (WP1 helper extraction before WP4).
- `sys/src/lib/r9-identity-transport/tests/framing.rs` shared with WP1 ripple (grant/credential pin bytes) and WP4 regenerated bounds.
- `port/src/{mesh.rs,exportfs.rs,forward.rs,reclaim_batch.rs}`, `port/src/mesh/certified.rs`, `port/src/exportfs/*`, `port/src/devmnt.rs` shared with WP3; WP4 must start after WP3 lands or use serial ownership.
- `sys/src/libstd_r9/examples/factotum/src/{lib.rs,fs.rs,rpc.rs,proto/mod.rs,vault*,login.rs}` shared with WP2 (vault/profiles) and WP5 (beacon tests/dispatch); **highest multi-WP conflict file**.
- `sys/src/libstd_r9/examples/cpusrv/src/{main.rs,session.rs,client.rs,cpu_handler.rs,cpu_vfs.rs,e2e*}` shared with WP5 (discovery dial uses canonical segmented Noise) and WP2 (enrollment fixtures).
- `tools/r9term` crates shared with WP2 (enrollment/profile) and WP5? (is4 client) / WP4 terminal session.
- `sys/src/libstd_r9/examples/is4live` + `gates/mesh/is4-*` + `tools/r9term/crates/r9term-desktop/examples/is4-peer.rs` are cross-cutting test fixtures; plan WP8 mentions optional `is4live` rename.

### WP5 — `MeshBeacon` and canonical discovery

**Plan-owned groups**
- `sys/src/libstd_r9/examples/beacon/` (`Cargo.toml`, `Cargo.lock`, `src/{lib.rs,main.rs}`)
- `sys/src/libstd_r9/examples/discover/` (`Cargo.toml`, `Cargo.lock`, `src/{lib.rs,main.rs,route.rs}`)
- `sys/src/libstd_r9/examples/factotum/src/proto/mesh_beacon.rs`, `src/proto/mod.rs` (`mesh_beacon_sign`/`mesh_beacon_verify` dispatch already unversioned), beacon tests in `src/lib.rs`
- `sys/src/libstd_r9/examples/migctl/src/discovery.rs`, `src/{lib.rs,main.rs,cli.rs,control.rs}`, `tests/drain.rs`
- `sys/src/libstd_r9/examples/rio/src/vdesk.rs` (Rustdoc reference)
- `nix/modules/r9/{network-time.nix,boot-storage.nix}` (discovery config only)
- `xtask/manifests/{arm64,amd64}/` (beacon/discover programs and images; `arm64/{suite,bootfs}.toml`, `amd64/suite.toml`, `desktop-base.toml` references)
- `gates/mesh/{discovery-a.tail,discovery-b.tail,two-vm-discovery.expect}`, `nix/gates/mesh-discovery-{a64,x64}.sh`, `gates/nix/mesh-discovery-{a64,x64}.nix`
- `docs/r9-mesh-service-discovery.md` (active design/example + minimega oracle; outside publish-wiki canonical dirs)
- `sys/src/libstd_r9/examples/is4live/` consumes discovery/beacon/provisioning? (currently provision.rs mentions `beacon_required_groups` in wizard/inst; check gate identities)
- `gates/mesh/rbac-telemetry*.nix` / `nix/gates/mesh-telemetry-*.sh` invoke discover (coordinate with WP3/WP6)

**Hotspots**
- Beacon constants are duplicated across `beacon/src/lib.rs`, `factotum/src/proto/mesh_beacon.rs`, and imported by `discover`; WP0 central owner needed before WP5 (contract now names `R9BEACON` / `r9 mesh beacon sig\0`).
- `factotum/src/{lib.rs,proto/mod.rs,rpc.rs,fs.rs}` shared with WP2/WP4; WP5 is last code WP before WP6 so sequencing avoids conflict if WP2/WP4 land first.
- `nix/modules/r9/boot-storage.nix` shared with WP6 config cleanup; `nix/modules/r9/network-time.nix` discovery section WP5.
- `xtask/manifests/{arm64,amd64}` shared with WP6/WP8 (fixtures/manifests); update discover/beacon paths together with content.
- `docs/r9-mesh-service-discovery.md` shared with WP7; assign technical spec update to WP5 and final historical/links decision to WP7 or document in WP5.

### WP6 — remove legacy surfaces / configuration cutover

**Plan-owned groups**
- `nix/modules/r9/{programs-users.nix,boot-storage.nix,security-mesh.nix}`, `nix/modules/r9-node-options.nix`
- `sys/src/libstd_r9/examples/r9-rebuild/src/{generation.rs,bootstrap.rs}`, `tests/{lb2.rs,factory_reset.rs,generation.rs}` (tests discovered)
- `sys/src/libstd_r9/examples/inst/src/{wizard.rs,lib.rs}`, `tests/*`
- `sys/src/lib/r9-nixcfg/` (`src/emit.rs`, `src/schema/{mod.rs,security_mesh.rs,programs_users.rs,boot_storage.rs}`, `src/rbac_quota.rs`, `tests/*`, `Cargo.lock`)
- `gates/nixcfg/fixtures/*` (valid/invalid security/enroll/RBAC/roads fixtures), `gates/nixcfg/parity-fixtures.nix`, `tools/nixcfg-parity/{src,tests,Cargo.lock}`
- `tools/perm-suites/` legacy fixtures/README (with WP3)
- `xtask/fixtures/desktop/mesh/{glenda.vault,login.keys,revoked.roar,users,users.sig}`, `xtask/manifests/{arm64,amd64}/desktop-base.toml`, `tools/nixcfg-parity/tests/desktop_content.rs`
- `gates/mesh/{rbac-telemetry.nix,rbac-telemetry-v2.nix}` (rename/remove only when contents/references updated together)
- `gates/nix/r9pkgs-switch/join.r9join`, `xtask/fixtures/installer/*.tsv`, `gates/installer/validate-fixtures.sh`
- Root `Cargo.toml`, `Cargo.lock` + 150 `Cargo.toml` manifests and nested `Cargo.lock`s (normal Cargo regeneration; see hotspots)
- Full no-compatibility audit command in plan §WP6.

**Discovered additions**
- `sys/src/libstd_r9/examples/r9-rebuild/tests/*` reference config emission/selectors.
- `nix/gates/desktop-root-evidence.sh` references desktop fixtures; `nix/launch/image.nix` verifies desktop staging.
- `tools/nixcfg-parity` fixture list (`src/lib.rs`), `gates/nixcfg/parity-fixtures.nix`.
- `sys/src/lib/r9-nixcfg/tests/support/options_audit.rs`, `tools/nixcfg-parity/tests/options.rs` whitelist `vaultVersion`/`noiseIkV2`/`offlineV2` artifacts.
- `fossil/src/fs.rs`, `port/src/*` legacy aliases (if any remain after WP1–5).

**Hotspots**
- **Cargo workspace vs standalone crates:** root `Cargo.toml` workspace excludes `r9-rbac`, `r9-roads`, `r9-identity-store`, `r9-identity-transport`, `r9-pkgstore`, `r9-nixcfg`, `r9-desktop-config`; each keeps its own `Cargo.lock`; example crates have nested `Cargo.lock` too. 150 `Cargo.toml` manifests exist. Never let parallel WPs regenerate the same lock; prefer `--locked` in audits and one lock-regeneration owner per wave.
- **Selectors/emitters duplicated across Nix and Rust:** `vaultVersion`, `noiseIkV2`, `offlineV2` appear in `nix/modules/r9/security-mesh.nix`, `nix/modules/r9-node-options.nix`, `sys/src/lib/r9-nixcfg/src/schema/security_mesh.rs`, `emit.rs`, plus fixtures/tests.
- **Fixture generators/freshness:** no standalone generator script for `xtask/fixtures/desktop/mesh/*` was found by search; references are `tools/nixcfg-parity/tests/desktop_content.rs` (manifest path/existence checks), `nix/gates/desktop-root-evidence.sh`, and many consumer tests (`meshsetup`, `factotum`, `enroll`, `cpusrv`, `nettools`, `meshsession`). Plan task 6 assumes canonical generator/freshness test; WP6 must identify/establish it rather than hand-editing signed bytes.
- **Lockfiles likely touched across WPs:** WP2 `domctl`, `enroll`, `enrollsrv`, `meshsetup`, `crlsync`, `factotum`, `r9-issuer`, `r9-identity-store`, `tools/r9term`; WP3 `r9-rbac`, `perm-suites`, `nixcfg-parity`, `r9-roads`, `r9-nixcfg`; WP4 `r9-identity-transport`, `factotum`, `meshsession`, `cpusrv`, `tools/r9term`; WP5 `beacon`, `discover`, `migctl`; WP6 root and final cleanup.
- **Docs with old identifiers outside publish scope:** `docs/r9-mesh-service-discovery.md` (WP5 special), `docs/installer/*` (active guided work), `docs/cert-verify-chain-design.md`, `docs/*-plan.md`, `docs/mesh-telemetry/*` etc. Plan says do not rewrite historical records; current installer/active specs need disposition.

### WP7 — canonical wiki / HowItWorks rewrite

**Plan-owned groups**
- All canonical pages listed in §1.2 and `HowItWorks.md`.
- `docs/development/documentation.md`: contract updates.
- New terminology checker (not present) + tests/fixtures; `.github/workflows/publish-wiki.yml` update alongside `tools/check-docs-links.py`, `check-mermaid.py`, `publish-wiki.py`.
- `ds/IDSET64.md` (with WP1), `docs/r9-mesh-service-discovery.md` (with WP5), `docs/experiments/minimega/suites/discovery.md`.

**Hotspots**
- `tools/publish-wiki.py` canonical scope is 77 pages; changing directory scope affects sidebar/publish workflow; keep terminology checker separate as plan prefers.
- No overlap with code WPs if WP7 starts after WP6; avoid editing docs owned by WP1/WP5 during their implementation.
- `docs/history/events/identity-enrollment-migration.md` must preserve v3 migration terminology correctly.

### WP8 — final verification / publication review

- No production file group in plan except optional `is4live` rename (crate + `gates/mesh/is4-*` + `tools/r9term/crates/r9term-desktop/examples/is4-peer.rs` + commands/docs references) if canonical fixture naming requires it.
- Verification commands span root workspace and all standalone manifests; target/ and console artifacts generated (not committed).
- Live gates use `nix run .#boot-r9-mesh-*`, `gates/mesh/is4-clients.sh`, `is4-live-a64.sh` with env vars; scripts/flake outputs present (see §6).

### Cross-WP shared-file hotspot summary

| Path / group | WPs | Conflict | Proposed rule |
|---|---|---|---|
| `crypto/src/cert.rs`, `crypto/src/noise_ik.rs` | WP1, WP4 | helper extraction vs v2 promotion/legacy removal | WP1 lands first; defines shared helper exports; WP4 consumes; no legacy aliases |
| `crypto/src/{identity*,key.rs,mac.rs}` | WP1, all consumers | public API/constant/size changes ripple across crates | WP1 single owner; compile-check dependents before commit |
| `sys/src/lib/r9-rbac/src/{lib.rs,quota.rs,membership*,membership/wire.rs}` | WP3 (+WP0 constants) | duplicated magic/labels in same crate | WP3 single owner; central constant module chosen in WP0 |
| `sys/src/libstd_r9/examples/domctl/{Cargo.toml,src/lib.rs,src/main.rs}` | WP2, WP3 | enrollment CLI/features + RBAC CLI wiring | one writer; WP2 owns glue, WP3 rebases/lands rbac files and later integration patch |
| `sys/src/lib/r9-nixcfg/{src/emit.rs,src/schema/security_mesh.rs,schema/mod.rs}` + `nix/modules/r9/{security-mesh,node-options}.nix` | WP2, WP3, WP6 | factotum/enroll options + RBAC/quota schema + selector removal | serialize in one config integrator or run WP2/WP3 sequentially in shared worktree |
| `sys/src/libstd_r9/examples/factotum/src/{lib.rs,fs.rs,rpc.rs,proto/mod.rs}` | WP2, WP4, WP5 | vault/profile, noise/segmented RPC, beacon tests/dispatch | WP2 → WP4 → WP5 serialization; WP5 last |
| `sys/src/libstd_r9/examples/factotum/src/{vault*,proto/noise_ik*,proto/mesh_beacon.rs}` | WP2, WP4, WP5 | module rename/deletion | directory-level ownership per WP as above |
| `port/src/{mesh.rs,exportfs.rs,forward.rs,reclaim_batch.rs}`, `port/src/{mesh,exportfs}/*` | WP3, WP4 | RBAC/quota/cap grant + transport/export/migration | WP3 then WP4 (dependency order already requires WP3 before WP4 completion) |
| `port/src/{devmnt.rs,devproc.rs,proc_mig.rs,migration_wire.rs,principal.rs,aead_loop*}` | WP4 (+WP5 discovery dial?) | transport/migration; CPU/identity snapshot | WP4 owns; WP5 consumes canonical transport after WP4 |
| `sys/src/libstd_r9/examples/roadssrv/*` | WP2, WP3 (undispositioned) | legacy MeshCert/CRL/R9EB1/R9POP01 producer | must be assigned before WP2 starts; suggested WP2 producer + WP3 verifier |
| `sys/src/lib/r9-identity-transport/tests/framing.rs` | WP1 ripple, WP4 | pinned R9GRANT2/R9CRED02 bytes change when identity layout changes | WP1 updates/regenerates or explicitly defers with failing-free pin strategy; WP4 regenerates final bounds |
| `ds/IDSET64.md` | WP1, WP7 | contract text + final wiki | WP1 owns technical edits; WP7 final consistency pass after WP6 |
| `docs/r9-mesh-service-discovery.md` | WP5, WP7 | active spec vs canonical docs | WP5 updates bytes/spec; WP7 marks historical/link in final pass |
| `nix/modules/r9/boot-storage.nix` | WP5, WP6 | discovery config + narrow UID/mask/selectors | WP5 discovery fields first, WP6 cleanup after |
| `xtask/manifests/{arm64,amd64}/*` | WP3?, WP5, WP6, WP8 | fixture paths/program entries/desktop fixtures | WP6 owns final manifest regeneration; WP5 coordinates beacon/discover entries |
| `Cargo.toml`/`Cargo.lock` (root + nested per-crate locks) | WP1–WP6, WP8 | manifest features/deps cause lock churn | one designated lock owner per wave; use `--locked`; root lock final at WP6 |
| `gates/nixcfg/fixtures/{valid-sec-roads-mig.nix,valid-mesh-rbac-quotas.nix}`, `gates/mesh/rbac-telemetry*.nix` | WP2 (selectors), WP3 (RBAC), WP6 (cleanup) | selectors/RBAC/live gate content | fixtures serialized: WP3 RBAC content → WP6 selectors/renames; no parallel writes |
| `xtask/fixtures/desktop/mesh/*`, `gates/nix/r9pkgs-switch/join.r9join`, `xtask/fixtures/installer/*.tsv` | WP2, WP6, WP8 | legacy artifacts/guided-work expectations | regenerate in WP2/WP6 from canonical generators; never hand-edit signed bytes |
| `tools/r9term/{Cargo.toml,Cargo.lock}`, crates | WP2, WP4, WP8 (is4 example) | enrollment/profile vs session/transport; terminal client | WP2 lands enrollment; WP4 session/transport; coordinate lock |
| `sys/src/libstd_r9/examples/is4live/*`, `gates/mesh/is4-*`, `tools/r9term/crates/r9term-desktop/examples/is4-peer.rs` | WP4, WP5?, WP8 | old `factotum -2`/`login-v3` fixture + optional rename | decide rename in WP0/WP6; WP8 runs updated commands |

---

## 3. Proposed disjoint ownership batches

### Recommended worktree model
- Keep the **shared execution worktree** for the serial dependency chain (WP0 → WP1 → WP4 → WP5 → WP6 → WP7 → WP8) and for any shared glue. It preserves the prewarmed per-crate `target/` caches and avoids duplicate standalone-crate builds.
- Use **agent worktrees** only for genuinely disjoint scopes, primarily the plan's one allowed parallel window (WP2 || WP3) and WP7 page clusters, or sub-batches within a WP whose files do not overlap. Agent worktrees have separate `target/` caches (slower first build) and share `.git`; merge order and one integration owner per hotspot are required.
- No parallel writer on a listed hotspot. If two WPs need the same file, either run sequentially or assign one agent to own the file and have the other submit a patch/rebase.

### Batch 0 — WP0 (currently in progress)
- Research outputs `.planning/wp0/{names,beacon,rbac,sizes,storage,parity}.md` and frozen `CANONICAL-MESH-RBAC-CONTRACT.md`; this `inventory.md`. No production code.
- Decisions needed before WP1: central owner module for all magics/labels; `roadssrv` disposition; shared-helper boundaries in `crypto/src/{cert,noise_ik}.rs`; `idset64`/credential size ripple to `r9-identity-transport/tests/framing.rs`; guided-provisioning parity matrix; optional `is4live` rename.

### Batch 1 — WP1 (single owner, serialized sub-batches)
1a. DS set wire/vector/contract (`ds/src/roaring/idset64*`, `ds/vectors/idset64.rs`, `ds/IDSET64.md`).
1b. Crypto identity foundations (`crypto/src/identity*`, tests/vectors) and shared primitives (`key.rs`, `mac.rs`), dependent vectors in dependency order.
1c. Helper extraction/legacy retirement seam in `crypto/src/{cert,noise_ik,crl,userdir}.rs`; compile/test ripple with consumers and `r9-identity-transport/tests/framing.rs`.
- WP1 must land before WP2/WP3. Could split 1a vs 1b into agent worktrees only if 1a exposes frozen set bytes/constants first; 1b depends on 1a vectors, so sequential in one worktree is safer.

### Batch 2 — WP2 and WP3
**Option A (recommended): sequential in shared worktree** — WP2 then WP3 (or WP3 then WP2 if RBAC schema dependencies dictate), avoiding shared-file merges. Both are small enough that conflict overhead likely exceeds parallel gain.

**Option B: parallel agent worktrees after WP1 (per plan allowance), with strict carve-outs:**
- WP2 exclusive: `sys/src/lib/r9-issuer/`, `r9-identity-store/`, `enroll/`, `enrollsrv/`, `meshsetup/`, `crlsync/`, `roadssrv/` (producer side), `domctl/{Cargo.toml,src/lib.rs,src/main.rs,src/invite*.rs,src/issue_v2.rs,src/qr_iso18004.rs,src/render_*.rs,tests/qr_draw_e2e.rs}`, `factotum/src/vault*`, `tools/r9term/crates/{r9term-proto,r9term-desktop,r9term-android-ffi}/` + `tools/r9term/android-app/`, `r9-rebuild/src/bootstrap.rs`, `inst/src/*`, guided Nix/image files, guided fixtures (`join.r9join`, installer TSVs/docs/gates).
- WP3 exclusive: `sys/src/lib/r9-rbac/`, `domctl/src/rbac_*.rs` + `tests/rbac_*`, `port/` RBAC files, `fossil/src/{rbac.rs,fs.rs}` + `fossil/tests/rbac.rs`, `r9-roads/`, `fossilsrv/`, `chat-rs/`, `tools/perm-suites/`, `r9-nixcfg/src/rbac_quota.rs` + RBAC portions, `tools/nixcfg-parity/` (RBAC fixture expectations), `gates/nixcfg/fixtures/valid-mesh-rbac-quotas.nix`, `gates/mesh/rbac-telemetry*.nix`.
- **Deferred/shared queue owned by one integration agent:** `sys/src/lib/r9-nixcfg/src/{emit.rs,schema/mod.rs,schema/security_mesh.rs}`, `nix/modules/r9/{security-mesh.nix,node-options.nix}`, `gates/nixcfg/fixtures/valid-sec-roads-mig.nix`, root `Cargo.lock`. Apply WP2 and WP3 patches serially (e.g. WP2 first for domctl/Nix enrollment, WP3 second for RBAC schema/emit; or vice versa based on contract) before merging either branch.
- Lock ownership: WP2 owns its nested locks + `tools/r9term/Cargo.lock`; WP3 owns `r9-rbac/Cargo.lock`, `perm-suites/Cargo.lock`, `nixcfg-parity/Cargo.lock`, `r9-roads/Cargo.lock`; root lock not edited in parallel.
- Do not let WP2/WP3 both run `cargo` with lock-writing in the same worktree; pass `--locked` for verification.

### Batch 3 — WP4 (single owner; sub-batches serialized on hotspots)
- 4a `crypto/src/noise_ik*`, `crypto/tests/noise_ik.rs`, `r9-identity-transport/*` (after WP1).
- 4b `factotum` noise/migration/rpc/fs/lib, `meshesession`, `cpusrv`.
- 4c `port` migration/devmnt/mesh/aead_loop/exportfs/forward + port tests; relies on WP3 already landed for quota/export/mesh.
- 4d terminal clients `tools/r9term` crates, `nettools`, `r9term-vfs`, `is4live` old flags.
Could split 4a/4b/4c/4d into agent worktrees only if each avoids shared files (`factotum/lib.rs`, `port/src/mesh.rs`, `tools/r9term` are cross-cutting); otherwise one worktree serializes quickly.

### Batch 4 — WP5 (single owner)
- `beacon`, `discover`, `factotum` beacon slice, `migctl`, `rio/vdesk`, `nix/modules/r9/network-time.nix` + `boot-storage.nix` discovery slice, manifests/arm64/amd64 entries, gates mesh discovery + nix gate scripts, `docs/r9-mesh-service-discovery.md`, is4/gate identity fixtures.
- WP5 starts after WP4 (canonical Noise/credential ready). Keep `docs/r9-mesh-service-discovery.md` edits and gate fixtures in one owner; do not touch `nix/modules/r9/boot-storage.nix` cleanup fields beyond discovery (WP6 follows).
- If splitting beacon core vs gates/docs across agents, synchronize on contract constants/`mesh_beacon.rs` and gate identities; simpler as one batch.

### Batch 5 — WP6 (single owner, after WP2–WP5)
- Cleanup of Nix/Rust config, manifests/features/locks (root + nested), desktop/gates/installer fixtures, no-compat audit, `is4live` rename if decided in WP0/WP6, `r9-nixcfg`/Nix selector removal, `emit.rs` final shape.
- Run no-compat `rg` audit; classify remaining matches as historical/negative tests; regenerate fixtures through canonical generators/freshness tests.
- Decide root lock regeneration once; use `--locked` elsewhere.

### Batch 6 — WP7 (after WP6; parallelizable doc agents)
- One integration owner for `tools/publish-wiki.py`, new terminology checker, `check-docs-links.py`/`check-mermaid.py` wiring, `.github/workflows/publish-wiki.yml`, `docs/development/documentation.md`, `HowItWorks.md`.
- Disjoint page clusters for mesh/protocols, architecture/desktop/storage, experiments/reference/development/userland, history events/timeline. No code-WP docs edits active at this point.
- Verify `Verified against` values only after new-commit tests; local publish-wiki render to temp dir.

### Batch 7 — WP8 (shared worktree, verification only)
- Serial host/kernel suites, then cross-target builds (`target/std` writes), then live gates where venues exist; record skipped venues. Do not run alongside code WPs in the same worktree; record exact commit/commands. No push/publication without owner approval.

---

## 4. Independent protocol namespaces (do not collapse or blindly rename)

Per plan WP7 and WP0 contract line 62, these are separate protocol/domain namespaces, not versions of one mesh protocol:

1. **Discovery beacon** — `MeshBeacon`/`MeshBeaconV1` codec (`R9MSH1` legacy magic, beacon version/signature label). Files: `sys/src/libstd_r9/examples/beacon/`, `discover/`, `factotum/src/proto/mesh_beacon.rs`. Contract canonical: `R9BEACON`, `r9 mesh beacon sig\0`.
2. **Identity certificate / credential / CRL / directory / login** — `R9MC`, `R9CRED02`, `R9IDSET1` (set encoding, owned by `ds`, consumed by identity), `R9CRL002`, `R9US`, `R9LOGIN3`; legacy `R9CR`, `R9MC` v1, etc. Files: `crypto/src/{identity*,cert.rs,crl.rs,userdir.rs,key.rs,mac.rs}`, `ds/src/roaring/idset64*`.
   - **Grant** `R9GRANT2` and raw/segmented transport (`r9mesh1/2/3`, `start2`, `CapGrant`) belong to Noise/transport (`crypto/src/noise_ik*`, `r9-identity-transport`, factotum) — canonicalized in WP4, not identity decoding.
   - **Enrollment/storage** (`R9ENROL2`, `R9QR1/2`, `R9EB1`, `R9PP`, `R9POP002`, `r9enroll://v1|v2/`, `R9VAULT`, `R9PAIR01`, `R9LIST01`, `R9WIT001`, `R9ACK002`, `R9ISSU01`, `R9CLAIM2`, `R9EXPR02`, `r9-vault-v1*`) are separate persisted/onboarding surfaces owned by WP2; old ones are rejection-only.
3. **Authorization policy** — RBAC (`R9RBAC01`, both incompatible `R9RBAC02`, `R9QE0001`, `R9GROUP1`, scope/body/header labels) in `sys/src/lib/r9-rbac/` and consumers (`domctl`, `nixcfg`, `port`, `fossil`, `r9-roads`, `fossilsrv`). WP3 owns.
4. **Membership / effective-group views** — membership policy view (`R9GROUP1`, `SetRef`/principal/quota records) vs granted/effective group sets; not a version of identity wire format. Owned within WP3 policy design, using WP1 `IdSet64`.
5. **CPU clone reply** — `R9CPU1` (`OK R9CPU1 sid=... epoch=... nonce=...`). Files: `sys/src/libstd_r9/examples/cpusrv/src/{cpu_vfs.rs,cpu_handler.rs}`, `tools/r9term/crates/r9term-proto/src/handshake.rs`, `docs/mesh/cpu-service.md`, `docs/cpusrv-r9cpu-daemon-design.md`. Contract says unchanged unless touched; do not treat as identity version.
6. **Roads activation** — independent namespace `R9-ROADS-01` (Roads federation/activation identifier; production wire strings near it include `R9RSVC01`, `R9POP01`, `SERVICE_SIG_DOMAIN = "r9 roads svc sig"` in `sys/src/libstd_r9/examples/roadssrv/src/{types.rs,signing.rs}`; `R9-ROADS-01` also in `tools/perm-suites/src/fixture.rs` and design docs). Contract says unchanged unless touched; note `R9POP01`/`R9EB1` directly couple to WP2 legacy enrollment proof/bundle and need explicit disposition.
7. **Migration principal restoration** — identity-bearing migration snapshot/login block (`R9LOGIN3` legacy identity block; contract canonical `R9PSNAP\0` snapshot envelope with version bytes reserved zero, `R9LOGIN\0`; source `port/src/migration_wire.rs` magics `R9DIRTY1/R9PSNAP1/R9GPUST1/R9VENUS1/R9VMSNP1/R9TRCLM1/R9RRCLM1`, `MIG_WIRE_VERSION=1`; `port/src/proc_mig.rs` `R9SEGS01/R9PEXT01`; `port/src/devproc.rs` `PSNAP_WIRE_V3`; Factotum `migration.rs`). General migration snapshot versioning is a non-goal except identity-bearing snapshot/selection.
8. **Telemetry** — `R9MS`, `R9CS0001`, `R9CF0001` in `port/src/mesh_stats.rs` and `/net/mesh` namespace in `port/src/mesh.rs`; not swept except in-scope RBAC tag mentions.

**Explicit non-goals / do not sweep (plan §3):** Plan 9/`p9any`, Noise `Noise_IKpsk2` notation, QR ISO versions, VirtIO versions, Argon2 `V0x13`, Mermaid `stateDiagram-v2`, R9MS telemetry formats except RBAC tag mention, operational phases, policy/CRL/lease/session generation counters, general migration snapshot versioning, cleartext 9P `RFNOLEGACY`.

---

## 5. Old-identifier matches for WP6/WP7 planning

Scans below exclude `target/`, `**/target/`, and `.planning/` unless noted. Matches in tests/fixtures may be intentional negative tests; classify each before deletion.

### 5.1 WP6 audit-regex matches (plan §WP6 regex) — source/production/test files

Regex scanned: `MeshBeaconV1|MeshBeaconV2|R9MSH[12]|R9CRED02|R9CRL002|R9IDSET1|R9GRANT2|R9LOGIN3|R9ENROL2|R9QR[12]|R9POP002|R9RBAC0[12]|R9QE0001|R9GROUP1|r9mesh[123]|start2 proto=noise_ik|mesh_id_v2|profile-v2|serve-v2|session-v2|mount-v2|export-v2|invite-v2|issue-v2|stage-v2|noiseIkV2|offlineV2`

- **crypto:** `crypto/src/identity.rs`, `identity/credential.rs`, `identity/login.rs`, `identity/revocation.rs`, `noise_ik/v2.rs`, `noise_ik/v2/tests.rs`; tests `identity_envelopes.rs`, `identity_envelopes/revocation.rs`, `identity_envelopes/v2.rs`.
- **ds:** `ds/src/roaring/idset64.rs`, `idset64/wire.rs`, `ds/tests/idset64.rs`, `ds/vectors/idset64.rs`.
- **port:** `port/src/exportfs.rs`, `port/src/mesh.rs`, `port/src/mesh/certified.rs`, `port/src/principal.rs`, `port/tests/exportfs_rbac_reclaim.rs`.
- **fossil:** `fossil/src/fs.rs`.
- **sys/src/lib:** `r9-identity-transport/src/segments.rs`, `tests/framing.rs`; `r9-issuer/src/storage.rs`; `r9-identity-store/src/{storage.rs,witness.rs}`; `r9-nixcfg/src/emit.rs`, `schema/mod.rs`, `schema/security_mesh.rs`, `tests/support/options_audit.rs`; `r9-rbac/{Cargo.toml,src/lib.rs,src/membership.rs,src/membership/wire.rs,src/membership/writer.rs,src/quota.rs,tests/membership.rs,tests/quota.rs}`; `r9-roads/src/lib.rs`.
- **sys/src/libstd_r9/examples:**
  - `beacon/src/{lib.rs,main.rs}`; `discover/src/{lib.rs,main.rs}`; `factotum/src/{lib.rs,fs.rs,rpc.rs,proto/mesh_beacon.rs,vault/v2.rs,vault/v2/provision.rs,vault/v2/tests.rs}`; `domctl/{Cargo.toml,src/lib.rs,src/main.rs,src/invite.rs,src/issue_v2.rs,src/rbac_compile.rs,src/rbac_wire.rs,tests/qr_draw_e2e.rs}`; `enroll/{Cargo.toml,src/lib.rs,src/main.rs,src/provision_v2.rs,tests/offline_v2.rs,v2/src/lib.rs}`; `enrollsrv/{Cargo.toml,src/lib.rs,src/main.rs,src/issue_v2.rs,tests/issue_v2.rs}`; `factotum` (above); `factotum/src/supervise.rs`, `crlview.rs`, `login.rs`, `meshkey.rs`, `meshkey_tests.rs`, `proto/noise_ik.rs`, `noise_ik_tests/chain.rs`; `meshsetup/src/provision.rs`, `tests/provisioning.rs`; `fossilsrv/src/{handler.rs,main.rs,policy.rs}`; `chat-rs/src/{lib.rs,srv.rs}`; `cpusrv/src/{admission.rs,certified.rs,cpu_handler.rs,cpu_vfs.rs,e2e.rs,e2e/admission.rs,gen1_bridge.rs,main.rs,session.rs}` + `tests/role_inversion.rs`; `crlsync/src/tests.rs`; `inst/src/lib.rs`; `is4live/src/{deploy.rs,provision.rs}`; `meshsession/src/{crl.rs,crl_tests.rs,lib.rs,ninep.rs,raw.rs,segmented/raw.rs,segmented/terminal.rs,segmented/tests.rs,tests.rs}`; `migctl/src/{discovery.rs,lib.rs}`, `tests/drain.rs`; `nettools/src/remote/exec.rs`, `exec/tests.rs`; `r9-rebuild/src/bootstrap.rs`, `tests/lb2.rs`; `rio/src/vdesk.rs`; `roadssrv/src/{crl_publisher.rs,signing.rs,types.rs,vfs.rs}` + `tests/{frost.rs,vfs.rs}`.
- **tools:** `perm-suites/{README.md,src/fixture.rs}`; `nixcfg-parity/tests/options.rs`; `r9term/android-app/.../{EnrollmentCoordinator.kt,QrEnrollmentScreen.kt}`; `r9term-android-ffi/src/{enroll.rs,jni_bridge.rs,qr_decode.rs,session.rs}`; `r9term-desktop/{README.md,src/cli.rs,src/enroll.rs,src/profile.rs,src/session.rs,tests/enrolled.rs,tests/enrolled_cpusrv.rs}`; `r9term-proto/src/{enrollment_v2.rs,enrollment_v2/qr.rs,handshake.rs,qr_enroll.rs}`, `tests/enrollment_v2.rs`; `r9term-vfs/src/server.rs` (matches extra old ids), plus `tools/r9term/Cargo.toml`/locks.
- **Current manifests/gates/fixtures:** `gates/mesh/rbac-telemetry-v2.nix`, `nix/modules/r9/{boot-storage.nix,network-time.nix,security-mesh.nix}`, `nix/modules/r9-node-options.nix`, `gates/nixcfg/fixtures/valid-sec-roads-mig.nix`, `xtask/manifests/{arm64/{bootfs,suite}.toml,amd64/{chain,suite}.toml}`, `xtask/fixtures/installer/{acceptance-checklist.tsv,negative-matrix.tsv}`, `gates/installer/validate-fixtures.sh`, `gates/nix/r9pkgs-switch/join.r9join`, `gates/nix/r9pkgs-switch/join.r9join` (see §5.3).

### 5.2 Additional legacy identifiers outside the WP6 regex (WP1/WP2/WP3/WP4/WP5/WP6)

Scanned: `R9MC`, `R9CR`, `R9US`, `R9QR1`, `r9enroll://v1/`, `R9EB1`, `R9PP`, `R9VAULT`, `R9PAIR01`, `R9LIST01`, `R9WIT001`, `R9ACK002`, `R9ISSU01`, `R9CLAIM2`, `R9EXPR02`, `R9DSC2`, `DiscoveryBeaconV2`, `MeshCert`, `RoaringCrl`, `SignedCrlHeader`, `CapGrant`, `ClientAuthPayload`, `r9mesh1/2/3`, `r9enrol2`, `R9CPU1`, `r9-vault-v1`, `r9 rbac body v1`, `r9 rbac hdr sig`, `R9-RBAC-01`, etc.

- **Crypto:** `crypto/src/{cert.rs,crl.rs,userdir.rs,identity.rs,identity/credential.rs,identity/directory.rs,noise_ik.rs,noise_ik/v2.rs}`; tests `cert.rs`, `cert_chain.rs`, `crl.rs`, `identity_directory.rs`, `identity_envelopes.rs`, `identity_envelopes/revocation.rs`, `noise_ik.rs`; `crypto/Cargo.toml`, `crypto/src/key.rs` (shared helpers).
- **Fossil/port:** `fossil/src/fs.rs`; `port/src/{devmnt.rs,exportfs.rs,forward.rs,migration_wire.rs,mesh.rs,principal.rs,proc_mig.rs,reclaim_batch.rs}`, `port/Cargo.toml`; tests `port/tests/{aead_exportfs.rs,exportfs_rbac_reclaim.rs,proc_snap_wire_v2_test.rs,proc_mig_test.rs}`.
- **sys/src/lib:** `r9-identity-store/src/{storage.rs,witness.rs}`; `r9-identity-transport/{src/segments.rs,tests/framing.rs}`; `r9-issuer/{README.md,src/storage.rs}`; `r9-nixcfg/src/{emit.rs,schema/mod.rs,schema/security_mesh.rs,schema/programs_users.rs,rbac_quota.rs}` and tests; `r9-rbac/{src/lib.rs,src/membership.rs,src/membership/wire.rs,src/membership/writer.rs,tests/membership.rs,tests/quota.rs}`; `r9-roads/src/lib.rs` (+ `Cargo.lock`?).
- **Userland examples:** `beacon/src/lib.rs`; `discover/src/lib.rs`; `cpusrv/src/{admission.rs,certified.rs,cpu_handler.rs,cpu_vfs.rs,e2e.rs,e2e/admission.rs,gen1_bridge.rs,main.rs,session.rs}` + `tests/role_inversion.rs`; `crlsync/src/tests.rs`; `domctl/src/{invite.rs,issue_v2.rs,lib.rs,main.rs,rbac_compile.rs,rbac_wire.rs,render_draw.rs,render_utf8.rs}` + `tests/{qr_draw_e2e.rs,rbac_domctl_gates.rs}`; `enroll/{Cargo.toml,src/lib.rs,src/tests.rs,tests/offline_v2.rs}`; `enrollsrv/{Cargo.toml,src/cert_signer.rs,src/crl.rs,src/issue_v2.rs,src/issue_v2/durable.rs,src/issue_v2/durable/delivery.rs,src/main.rs,src/namespace.rs,src/pop_tracker.rs,src/service.rs,src/wire_bundle.rs}`; `factotum/src/{crlview.rs,lib.rs,login.rs,login/tests.rs,meshkey.rs,meshkey_tests.rs,noise_ik_tests/chain.rs,proto/mesh_beacon.rs,proto/noise_ik.rs,proto/noise_ik_v2.rs,proto/noise_ik_v2/resident.rs,rpc.rs,supervise.rs,vault.rs,vault/v2.rs,vault/v2/provision.rs,vault/v2/tests.rs,fs.rs}`; `fossilsrv/src/{handler.rs,main.rs,policy.rs}`; `inst/src/{lib.rs,wizard.rs}`, `tests/widget.rs`; `is4live/src/{deploy.rs,provision.rs}`; `meshsession/src/{crl.rs,crl_tests.rs,lib.rs,ninep.rs,raw.rs,segmented/raw.rs,segmented/terminal.rs,segmented/tests.rs,tests.rs}`; `meshsetup/src/{main.rs,provision.rs,runtime.rs,state.rs}`, `tests/provisioning.rs`; `migctl/src/{discovery.rs,lib.rs}`, `tests/drain.rs`; `nettools/src/remote/exec.rs` + tests; `r9-rebuild/src/bootstrap.rs`, `tests/lb2.rs`; `rio/src/vdesk.rs`; `roadssrv/src/{crl_publisher.rs,signing.rs,types.rs,vfs.rs}`, `tests/{frost.rs,vfs.rs}`.
- **Tools/Kotlin:** `tools/perm-suites/{README.md,src/fixture.rs}`; `tools/r9term/android-app/.../{EnrollmentCoordinator.kt,QrEnrollmentScreen.kt}`; `r9term-android-ffi/src/{enroll.rs,jni_bridge.rs,qr_decode.rs,session.rs}`; `r9term-desktop/src/{cli.rs,enroll.rs,profile.rs,session.rs}`, tests `enrolled*.rs`; `r9term-proto/src/{enrollment_v2.rs,enrollment_v2/qr.rs,handshake.rs,qr_enroll.rs}`, `tests/enrollment_v2.rs`; `r9term-vfs/src/server.rs`; `tools/r9term/crates/r9term-desktop/examples/is4-peer.rs`.
- **Nix/gates/manifests/config:** `nix/gates/{cpu-session-x64.sh,mesh-telemetry-a64.sh,mesh-telemetry-x64.sh,smoke-r9-auth-x64.sh,boot-r9-bootstrap*.sh}`; `gates/nix/{auth-x64.nix,r9pkgs-switch/join.r9join}`; `gates/mesh/two-vm-l2-{b.expect,common.tcl}`; `nix/modules/r9/{boot-storage.nix,programs-users.nix,security-mesh.nix}`; `xtask/manifests/{amd64/{chain,suite}.toml,arm64/{bootfs,suite}.toml}`; `xtask/fixtures/installer/*.tsv`; `gates/installer/validate-fixtures.sh`; `scripts/kvm-evidence.sh`; `x86_64/src/platform/q35/acpi.rs`; `xtask/fixtures/root/build/x86_64/root-tree/rc/bin/cpurc`; `xtask/src/main.rs`.
- **Docs with old ids (all markdown matches, not only publish scope):** see §5.4 and non-canonical list below.

### 5.3 Current fixture/manifest/gates content hits

| File | Old content observed |
|---|---|
| `xtask/fixtures/desktop/mesh/glenda.vault` | Binary starts with `R9VAULT` |
| `xtask/fixtures/desktop/mesh/revoked.roar` | Binary starts with `R9CR` (160 bytes) |
| `xtask/fixtures/desktop/mesh/users.sig` | Binary starts with `R9US` (144 bytes) |
| `xtask/fixtures/desktop/mesh/login.keys` | `key proto=mesh_ca/mesh_users/mesh_crl` lines (current desktop test domain) |
| `xtask/fixtures/desktop/mesh/users` | `1000:glenda::`, `g0:staff::glenda` text |
| `gates/nix/r9pkgs-switch/join.r9join` | Literal `r9enroll://v1/...` legacy join token |
| `gates/nixcfg/fixtures/valid-sec-roads-mig.nix` | `vaultVersion = "v2"`, `noiseIkV2.enable = true`, `offlineV2.enable = true` |
| `xtask/fixtures/installer/acceptance-checklist.tsv`, `negative-matrix.tsv` | `profile-v2`, `r9enroll`, guided-work expectations |
| `gates/installer/validate-fixtures.sh` | Requires phrase `profile-v2` in `docs/installer/mesh-enrollment-and-r9term.md` |
| `xtask/manifests/{arm64/{suite,bootfs},amd64/suite}.toml` | Stage `beacon`/`discover` programs (file names, not old wire magics); desktop-base manifests reference old desktop fixtures |
| `gates/mesh/rbac-telemetry-v2.nix` | Versioned filename; content uses RBAC/quota config; `nix/gates/mesh-telemetry-*.sh` invoke both `rbac-telemetry.nix` and `rbac-telemetry-v2.nix` |
| `nix/gates/mesh-discovery-{a64,x64}.nix` | `R9_PHASE_RESTART2` env var (phase counter, not old identifier; do not rename mechanically) |

`xtask/fixtures/desktop/mesh/*` generator: no standalone generator script found; tests reference files/paths (`tools/nixcfg-parity/tests/desktop_content.rs`, `nix/gates/desktop-root-evidence.sh`) and consumers (`meshsetup`, `factotum/vault`, `enroll`, `cpusrv`, `nettools`, `meshsession`). WP6 must locate/create the canonical regeneration/freshness path rather than hand-editing signed bytes.

### 5.4 Canonical documentation (WP7 publish scope: 77 pages)

Canonical scope from `tools/publish-wiki.py::canonical_files()` = `docs/README.md`, `docs/r9-nix-options-reference.md`, and all `*.md` under `docs/{architecture,configuration,development,desktop,experiments,history,mesh,protocols,reference,storage,userland}`.

**C.1 old wire identifiers (18 files; matches plan count 18):**
`docs/architecture/data-structures.md`, `docs/architecture/live-process-migration.md`, `docs/desktop/applications-and-terminal.md`, `docs/experiments/minimega/suites/discovery.md`, `docs/history/events/distributed-mesh.md`, `docs/history/events/identity-enrollment-migration.md`, `docs/history/events/mesh-telemetry.md`, `docs/mesh/cpu-service.md`, `docs/mesh/discovery-and-enrollment.md`, `docs/mesh/domains-and-domctl.md`, `docs/mesh/identity-and-credential-formats.md`, `docs/mesh/rbac-and-quotas.md`, `docs/mesh/roads.md`, `docs/mesh/telemetry-and-meshviz.md`, `docs/protocols/9p2000-aead.md`, `docs/reference/decisions.md`, `docs/reference/glossary.md`, `docs/storage/fossil-and-venti.md`.

**C.2 URI versions (2 files; matches plan):**
`docs/desktop/applications-and-terminal.md`, `docs/mesh/identity-and-credential-formats.md`.

**C.3 Cryptographic domain labels (4 files; matches plan):**
`docs/mesh/domains-and-domctl.md`, `docs/mesh/identity-and-credential-formats.md`, `docs/mesh/rbac-and-quotas.md`, `docs/protocols/9p2000-aead.md`.

**C.4 Versioned API/CLI/module surfaces (9 files found with plan Appendix C.4 regex; plan audit said 11 — likely broader audit definition/overlap):**
`docs/desktop/applications-and-terminal.md`, `docs/history/events/identity-enrollment-migration.md`, `docs/mesh/cpu-service.md`, `docs/mesh/discovery-and-enrollment.md`, `docs/mesh/domains-and-domctl.md`, `docs/mesh/identity-and-credential-formats.md`, `docs/mesh/rbac-and-quotas.md`, `docs/mesh/roads.md`, `docs/protocols/9p2000-aead.md`.

**C.5 Planning shorthand/opaque evidence labels (exact C.5 regex yields 36 canonical pages; plan audit said 25 current-topic + 15 history — counts differ due to regex breadth; re-run audit after edits):**
- Current-topic (22): `docs/architecture/live-process-migration.md`, `docs/architecture/security.md`, `docs/desktop/applications-and-terminal.md`, `docs/development/self-hosting.md`, `docs/development/testing-and-ci.md`, `docs/experiments/minimega/README.md`, `docs/experiments/minimega/suites/{cpusrv,discovery,migration-gpu,migration-proc,migration-vm,permissions-isolation}.md`, `docs/mesh/{cpu-service,discovery-and-enrollment,domains-and-domctl,telemetry-and-meshviz}.md`, `docs/protocols/9p2000-aead.md`, `docs/reference/{decisions,glossary,source-map,status-and-roadmap}.md`, `docs/userland/rc.md`.
- History (14): `docs/history/events/{aead-resilience,appearance-ornaments,distributed-mesh,early-smp-memory,identity-enrollment-migration,legacy-v1-boot-revival,libstd-elf64-factotum,mesh-telemetry,minimega-experiments,modern-shell-desktop,physical-hardware,track-p-harvey-retirement,v3-foundations}.md`, `docs/history/timeline.md`.

**WP7 explicitly named rewrite pages (all present):** `docs/mesh/{identity-and-credential-formats,discovery-and-enrollment,domains-and-domctl,cpu-service,rbac-and-quotas,roads,telemetry-and-meshviz}.md`, `docs/protocols/9p2000-aead.md`, `docs/desktop/applications-and-terminal.md`, `docs/storage/fossil-and-venti.md`, `docs/architecture/{data-structures,live-process-migration}.md`, `docs/experiments/minimega/suites/discovery.md`, `docs/reference/{decisions,glossary}.md`, `docs/development/documentation.md`, `HowItWorks.md`, plus all history pages in §1.2.

**Non-canonical docs with old identifiers (outside publish-wiki scope; current design/installer/telemetry/planning material):**
`docs/cert-verify-chain-design.md`, `docs/cpusrv-r9cpu-daemon-design.md`, `docs/domctl-qr-invite-design.md`, `docs/domctl_domain_authority_cli_libstd_r9.md`, `docs/enrollsrv-claim-responder-design.md`, `docs/installer/{acceptance,mesh-enrollment-and-r9term,networking-and-remote-packages}.md`, `docs/mesh-telemetry/{HANDOFF,VERIFICATION,mesh-telemetry-implementation-plan}.md` + `docs/mesh-telemetry/Plan r9 *.md` + `decisions/*`, `docs/meshcerts_roaringbitmap_crl_integration.md`, `docs/minimega-experiments/EXPERIMENTS.md`, `docs/nixcfg-coverage/wave-1b-security-mesh-mig.md`, `docs/proc-migration/{README,wave-0-port-contract}.md`, `docs/r9-adr-008-aligned-migration-plan.md`, `docs/r9-domctl-rbac-design.md`, `docs/r9-gpui-2b-vdbar-vdesk-plan.md`, `docs/r9-inst-cmd-design.md`, `docs/r9-m5-migd-aead-pager-plan.md`, `docs/r9-m6-gpu-venus-mig-plan.md`, `docs/r9-m7-vm-r9sl-mig-plan.md`, `docs/r9-m8-cluster-verification-plan.md`, `docs/r9-mesh-service-discovery.md` (WP5 active spec; root docs outside canonical_files), `docs/r9-nix-host-module-parity-plan.md`, `docs/r9-nixcfg-rebuild-plan.md`, `docs/r9-rbac-stacked-acl-spec.md`, `docs/r9-rebuild-cmd-design.md`, `docs/r9-roads-federated-identity-spec.md`, `docs/r9-roadssrv-daemon-design.md`, `docs/r9term-android-plan.md`, `docs/r9term-handshake-r9cpu-design.md`, `docs/threat-model.md`, `docs/upstream_backport_plan.md`, `docs/r9-m1-virtioport-cc-plan.md`, `docs/r9-m3-proc-dirty-tlb-plan.md`, `docs/r9-m4-reclaim-batch-plan.md`, `docs/r9-mesh-permissions-and-test-plan.md`, `docs/r9-gpui-4-chat-r9sl-plan.md`, `docs/r9-desktop-convergence-plan.md`, `docs/r9-gpui-2b-vdbar-vdesk-plan.md`, `docs/launch-base/wave-2-genesis-nvram-agent.md`, and other historical plan files. Plan says historical records may remain descriptive; active docs (`installer`, `r9-mesh-service-discovery`, `mesh-telemetry` current references) need explicit disposition.

---

## 6. Baseline test command feasibility

**Toolchain/environment**
- `cargo 1.95.0-nightly (efcd9f586 2026-01-23)`, `rustc 1.95.0-nightly (842bd5be2 2026-01-29)`, `rust-toolchain.toml` channel `nightly-2026-01-30` with rustfmt/rust-src/clippy/llvm-tools and targets `aarch64-unknown-none`, `riscv64gc-unknown-none-elf`, `x86_64-unknown-none`.
- Shell is in impure Nix environment; `nix`, `expect`, `node`, `npx` present. `.cargo/config.toml` defines `xtask` alias.
- Prewarmed root `target/` (~180 MB) and several standalone `target/` directories exist (`r9-issuer`, `r9-identity-store`, `r9-rbac`, `beacon`, `factotum`, `domctl`, `enroll`, `meshsetup`, `tools/r9term` observed); crates without local target caches compile on first run but have manifests/locks present.

**Commands run (read-only verification; passed)**
- `cargo test -p ds --test idset64` → 7 passed.
- `cargo test -p crypto --test identity` → 3 passed.
- `cargo test -p crypto --test identity_directory` → 4 passed.
- `cargo test -p crypto --test noise_ik` → 2 passed.
- `cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml` → passed (membership/quota/doc suites; quota 7 passed).
- `cargo test --manifest-path sys/src/libstd_r9/examples/beacon/Cargo.toml` → exited 0.
- `python3 tools/check-docs-links.py` → rc=0.
- `cargo xtask --help` → works; `test`, `test-9p`, `test-user`, `check`, `clippy`, `std` subcommands present.
- Note: these ran after concurrent edits appeared in the worktree; exit codes confirm feasibility, not clean-baseline byte evidence.

**Limitations / caveats**
- `python3 tools/check-mermaid.py` did not finish in 120 s: it shells out to `npx --yes @mermaid-js/mermaid-cli@12.2.0` (download/network/render cost). `node`/`npx` exist; run in an environment with npm cache/network or preinstall `mermaid-cli`; this is not a script syntax failure.
- WP8 cross-target builds and live gates were not run (cost/venue): flake outputs for `boot-r9-mesh-{discovery,two-vm,telemetry}-{a64,x64}` and scripts `gates/mesh/is4-*` exist; `cargo xtask std` and `nix run .#...` require build/VM time and rust targets. Record venue-based skips explicitly per plan.
- All WP1–WP8 focused verification manifests/test files listed in the plan exist (see §1.2); host suites are feasible. Live gates require QEMU/minimega venues and are not runnable in this audit.
