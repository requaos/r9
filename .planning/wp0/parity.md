# WP0 canonical mesh/RBAC workflow parity audit

Date: 2026-12-28
Baseline: `6e8fe628fb0417704bebccdf46eb5da057343e1c`
Inputs: `.planning/CANONICAL-MESH-RBAC-PLAN.md`,
`.planning/desktop-milestone/RASPI4B-GUIDED-MESH-PROVISIONING-PLAN.md`,
current source, Nix configuration, and documented workflows in `docs/`.
Mode: read-only on production code; this is the only written file.

## 1. Executive summary

- **No required workflow is `complete` under the canonical contract yet.** Every workflow
  needs at least canonical renaming/cutover work (WP1–WP6). This is expected because WP0 has
  not frozen the canonical names/bytes.
- **The working default system is still the legacy stack.** The documented end-to-end paths
  use `MeshCert`, legacy `Noise_IKpsk2`, `R9QR1`/`r9enroll://v1/`, `R9EB1`, `R9PP`,
  `R9VAULT`, `R9CR`, `R9RBAC01`/quota `R9RBAC02`, `MeshBeaconV1`/`R9MSH1`, classic `migd`
  9P2000 TCP, and legacy factotum/`cpusrv`/`meshsetup` paths.
- **The improved (“v2”) stack is substantial but opt-in and incomplete as a replacement.**
  It exists behind Cargo features, explicit `-v2`/`-2`/`start2`/`profile-v2` names, host-only
  commands, and isolated `serve-v2`/`mount-v2`/`export-v2` modes. Its strongest pieces are:
  identity/credential/CRL/set codecs, issuer ledger/witness, offline enrollment codecs/staging,
  certified CPU/import/export admission, protected Factotum resident profiles, and quota
  enforcement. Missing or unintegrated pieces are: default canonical enrollment serving and
  client provisioning, desktop/Android canonical enrollment, canonical guided `meshsetup`,
  unified full-width RBAC, `MeshBeacon`, canonical mount/export parity, canonical `crlsync`,
  and canonical identity-bearing migration.
- **Two incompatible `R9RBAC02` implementations exist.** The quota-bearing
  (`r9-rbac/src/quota.rs`, 160-byte header) and membership-only
  (`r9-rbac/src/membership*`, 192-byte header, `R9GROUP1` directory arena) implementations
  share a magic but not a contract. A placeholder repair by renaming/dual-reading is
  forbidden; WP0 must freeze a unified schema (plan §4.3, WP3).
- **Guided provisioning is implemented on the legacy artifacts that the cutover retires.**
  `meshsetup` and `r9term-desktop enroll` are real, host-tested work, but they are built on
  `R9QR1`/`r9enroll://v1/`, legacy `MeshCert`, legacy signed `users`, `R9CR`, `R9VAULT` v1,
  and “pinned and `profile-v2` unchanged” requirements. They need a canonical port and
  explicit reconciliation; see §3.
- **Functional removals need owner acknowledgment** where legacy behavior is not currently
  covered by a canonical equivalent: legacy pinned empty-certificate login, legacy writable
  `#m` mount/export and its RBAC/quota enforcement scope, `rx`/`rexexec`, anonymous-process
  migration (if WP4 task 9 is enforced), and any Roads federation/FROST/pairwise or
  discovery group-admission behavior not ported. These are listed in §3.5 and §5.

### Legend

Status vocabulary for the matrix:

- `complete` — canonical unversioned implementation exists and meets documented workflow
  parity with current tests.
- `needs implementation` — either a partial/opt-in/interim-named implementation exists and
  must be promoted/completed, or no canonical implementation exists yet.
- `intentionally unsupported` — deliberately removed; must be recorded with explicit owner
  acknowledgment.

Agents are suggested work-package owners, not additional production components:

- `A-ID` = WP1 identity (`ds`, `crypto`, vectors)
- `A-ISS` = WP2 issuer/state/enrollment server/client libraries (`r9-issuer`,
  `r9-identity-store`, `domctl`, `enrollsrv`, `enroll/v2`, factotum vault)
- `A-CLI` = WP2 client/guided integration (desktop, Android, `meshsetup`, `inst`,
  `r9-rebuild`, Nix profile)
- `A-RBAC` = WP3 unified RBAC
- `A-XP` = WP4 Noise/transport/Factotum/CPU/import/mount/export/migration
- `A-DISC` = WP5 `MeshBeacon`/discovery
- `A-CFG` = WP6 deletion/configuration/fixtures
- `A-DOC` = WP7 documentation/wiki
- `A-VER` = WP8 regression/live evidence

## 2. Workflow matrix

| Workflow | Current production path(s) | Canonical path exists? Status | Files / agents needed | Acceptance tests |
|---|---|---|---|---|
| **Authority issuance, delegation, rotation** | Legacy default `domctl init-ca`, `gen-node`, `sign-pub`, `issue-cert`, `pack-crl`, `inspect`, `users`; `crypto::cert`, `crypto::userdir`. Opt-in `r9-issuer` (`Issuer::register/open/reserve_certificate/rotate/retire`, `R9ISSU01` ledger) and `domctl::issue_v2::Writer` behind `issue-v2`; `enrollsrv::issue_v2::durable::Owner` behind `issue-v2`; witness binary `r9-witness`; no default v2 CLI/daemon. | **needs implementation** — durable ledger/rotation/witness and issuance/approval libraries exist, but only feature-gated host libraries; no operator CLI/daemon, and all names/labels/storage are interim versioned. | `sys/src/lib/r9-issuer`, `sys/src/lib/r9-identity-store`, `sys/src/libstd_r9/examples/domctl/src/{lib,main,issue_v2,invite_v2}.rs`, `enrollsrv/src/{lib,main,issue_v2,issue_v2/durable*}.rs`, `nix/modules/r9/security-mesh.nix`, `r9-nixcfg`; `A-ID`, `A-ISS`, `A-CFG` | Existing: `r9-issuer/tests/lifecycle.rs`; `r9-identity-store/src/tests.rs` + `tests/custodian.rs`; `enrollsrv/tests/issue_v2.rs`. New: canonical fresh-state issue/delegate/rotate/retire through production CLI/daemon; crash/restart/witness fencing; old ledger/credential/CRL labels rejected; cross-target build; operator flow fixture. |
| **Online/offline enrollment** | Legacy offline: `domctl invite --mode offline`; `auth/enroll -k` + `auth/enroll invite`; `R9QR1`/`R9EB1`/`R9PP`, `R9VAULT`; `meshsetup invite` reuses `domctl` builder. Legacy online: `domctl invite --mode ticket`; `enrollsrv serve` 9P claim/PoP; `auth/enroll -p` gateway PoP; in-memory pending/activity-triggered reaper. Opt-in v2: `domctl invite-v2 offline/ticket` (render only, `invite-v2`); `auth/enroll stage-v2` (public host staging only); `enroll::provision_v2` library host-only; `enrollsrv::issue_v2::Claims`/durable owner; `enrollsrv provision-route-v2` host subcommand; no default `enrollsrv serve-v2` route or client. | **needs implementation** — canonical codecs/staging/issuance/claim libraries exist, but no default end-to-end online or offline flow; `stage-v2` does not generate keys/provision factotum/vault; production provisioning is a library; names/URIs/labels are interim versioned. | `domctl/src/{invite,invite_v2,issue_v2}.rs`, `enroll/src/{lib,main,provision_v2}.rs`, `enroll/v2`, `enrollsrv/src/{service,service*,wire_bundle,namespace,ticket_store,issue_v2*}.rs`, `factotum/src/vault/v2*`, `r9term-proto/src/enrollment_v2*`, `r9-issuer`, `r9-identity-store`; `A-ID`, `A-ISS` | Existing: `enroll/tests/offline_v2.rs`; `enroll/src/tests.rs`; `enrollsrv/tests/issue_v2.rs`; `r9term-proto/tests/enrollment_v2.rs`. New: canonical fresh empty-state online + offline enrollment through default server/CLI/factotum; SAS/file commitment/chain verification; cancellation leaves identity intact; protected vault provisioning and reconnect; restart/expiry/rotation/revocation; old `R9QR1`/`R9QR2`/`R9EB1`/`R9ENROL2`/`R9PP`/`R9POP002` rejection; maximum bundle/QR bounds. |
| **Desktop enrollment and persistence** | `r9term-desktop enroll --name` / `connect --name` / `--enrolled-profile`: `Login::Enrolled` using `R9QR1` offline only (online tickets refused), `r9term-proto/src/qr_enroll.rs`, saved `client.key` + `enrollment` version 1 under `0700` dirs / `0600` files. `--profile-v2 <name> --factotum-rpc <path>`: certified terminal via protected Factotum Resident profile, no desktop local enrollment/profile store. Pinned `--psk` + `--server-pub`: legacy static handshake with empty certificate. | **needs implementation** — legacy enrolled flow is complete for its frozen bundle contract, but canonical identity/QR/profile migration does not exist. `enrollment_v2` codec exists in `r9term-proto` only; desktop does not consume or persist it. Pinned legacy mode cannot survive the canonical wire break unchanged. | `tools/r9term/crates/r9term-proto/src/{qr_enroll,enrollment_v2*}.rs`, `r9term-desktop/src/{cli,enroll,profile,session}.rs`, `meshsession/src/segmented/terminal.rs`, `factotum/src/proto/noise_ik_v2*`; `A-CLI`, `A-XP` | Existing: `r9term-desktop/tests/{enrolled,enrolled_cpusrv}.rs`; `r9term-proto/tests/enrollment_v2.rs`; CLI tests (`cli.rs`). New: canonical fresh enroll + restart/reconnect from persisted canonical profile; wrong/altered URI/SAS/key/PSK/CA/endpoint refusal; no empty-cert fallback; old profile version/QR/bundle rejected; no secret in output/argv. Guest/bare-metal evidence separately pending. |
| **Android enrollment and persistence** | `EnrollmentCoordinator.kt` / `QrEnrollmentScreen.kt` / `MainActivity.kt`: `R9QR1` preview/verify/claim via `r9term-android-ffi/src/{enroll,qr_decode,jni_bridge}.rs`; X25519 key sealed in Android Keystore AES-GCM; enrollment JSON in `SharedPreferences`; offline bundle verifies in place; online ticket uses HTTP POST to `enroll_endpoint`. Managed profile: MDM `RestrictionsManager` keys `r9_endpoint`, `r9_domain`, `r9_profile_v2`, `r9_factotum_rpc` -> `nativeConnectProfile` -> segmented terminal with Factotum Resident profile. | **needs implementation** — only legacy R9QR1 enrollment/storage and managed certified connect path exist; no canonical v2 enrollment/QR/profile persistence; online claim HTTP path has no matching `enrollsrv` HTTP route in current source (tests exercise preview/verify, not a served HTTP claim flow). Physical-device provisioning unproven. | `tools/r9term/android-app/app/src/main/kotlin/io/r9/term/{EnrollmentCoordinator,QrEnrollmentScreen,MainActivity}.kt`, `tools/r9term/crates/r9term-android-ffi/src/{enroll,qr_decode,session,jni_bridge}.rs`, `r9term-proto`; `A-CLI`, `A-XP` | Existing: FFI unit/loopback tests (`session.rs`, `enroll.rs`, `qr_decode.rs`), host `is4-clients.sh` desktop/Android profile handshake/revocation. New: canonical URI decode, canonical profile persistence/Keystore reconnect, managed-profile config rename; old R9QR1/URI/profile rejection; wrong SAS/PSK/CA/secret refusal; managed-device and physical Android matrix remains a separate pending venue. |
| **Guided Raspberry Pi setup and reactivation** | Implemented `meshsetup` (`create`, `join`, `invite`, `show`, `verify`, `activate`, wizard) for legacy artifacts: `/adm/mesh/<domain>/` (`state`, `ca.key`, `ca.pub`, `dom.psk`, `server.x25519`, `server.ed25519`, `revoked.roar`, `users`, `users.sig`, `peers/*.cert`, `clients/*.invite`), legacy `MeshCert`/`SignedUsersHeader`/`R9CR`, `R9QR1` offline invite, factotum `mesh_ca`/`mesh_id role=server`/`mesh_peer !psk`, `/n/dom` + `/adm/mesh/login.keys`, `R9VAULT` v1 first-user/Wi-Fi sealing. `inst` wizard calls `meshsetup::create_domain` / `join_domain` (`--join-material-dir`); `r9-rebuild` `staged_join_identity`; `nix/profiles/raspi4b.nix` `meshsetup-activate` after factotum/ramfs before units. | **needs implementation** — no canonical implementation; all persisted/displayed artifacts and transport are legacy. Must preserve UX/custody/idempotence/activation while porting to canonical enrollment/identity/vault/transport (see §3). | `sys/src/libstd_r9/examples/meshsetup/src/*`, `inst/src/{lib,net_bridge,wizard}.rs`, `r9-rebuild/src/bootstrap.rs`, `nix/profiles/raspi4b.nix`, `nix/pkgs/r9pkgs.nix`, `r9-nixcfg/src/pkgs.rs`, `factotum/src/vault*`, `domctl`, desktop; `A-CLI`, `A-ISS`, `A-XP`, `A-CFG`, `A-DOC` | Existing: `meshsetup/tests/{cli,provisioning}.rs`; `inst/tests/factory_flow.rs` (staged identity genesis); installer acceptance A22–A24/A29, N27–N34; `gates/installer/*`. New: all existing guided tests ported to canonical artifacts; no secret leaks; modes/atomic writes; join no local CA + SAS/groups; reboot activation before `cpusrv`; invite/add-client no rotation; old persisted state/QR/vault rejected; hardware A25–A29 separately still pending. |
| **Service discovery, health, roaming, revocation** | `beacon` (`MeshBeaconV1`, `R9MSH1`, fixed 208-byte frame / 144-byte TBS, `req_group:u64`, `cert_serial:u32`), `discover` legacy cert/CRL/grant validation, 30 s/330 s health with meshscale, immediate revoked prune, dead prune/zeroize, roaming mount `rebind` without fresh authentication, `/srv` + `/n/dom` projection, bounded relay cache but `Action::Relay` does not construct/decrement outer shim. Factotum `proto=mesh_beacon_sign/verify` legacy keys/certs/CRLs; `migctl/src/discovery.rs` legacy descriptors/masks/serials. | **needs implementation (no canonical path exists)** — `MeshBeacon` does not exist yet; WP5 depends on WP4 and WP0 Hard design problems 1–2 (credential-bound beacon signing key; admission/frame bounds). Group mask predicate cannot be mapped to canonical `IdSet64` by truncation/hash. | `sys/src/libstd_r9/examples/beacon/src/{lib,main}.rs`, `discover/src/{lib,main}.rs`, `factotum/src/proto/mesh_beacon.rs`, `migctl/src/discovery.rs`, `crypto/src/identity*`, `crypto/src/noise_ik/v2.rs`, `r9-identity-transport`, `nix/modules/r9/{network-time,boot-storage}.nix`, `xtask/manifests`, `gates/mesh/discovery-*`, `nix/gates/mesh-discovery-*`, docs; `A-ID`, `A-XP`, `A-DISC`, `A-CFG` | Existing: beacon/discover unit suites; factotum beacon tests; `migctl` `drain.rs`; live gates `boot-r9-mesh-discovery-{a64,x64}` and `two-vm` gates. New: canonical beacon signing-key provisioning + credential binding/rotation/revocation; bounded codec/tamper/oversized/malformed frame tests; canonical admission sets; full certificate refs; replay/relay/roamed/health/dead/revoked/descriptor tests; explicit `R9MSH1`/v1/old-label/narrow-serial/mask rejection; live gates repeated serially; multi-hop/minimega/physical limits stated, not inferred. |
| **CPU/import, mount/export, live revocation** | **CPU/import legacy:** `cpusrv serve/session`, `cpu`/`import` clients, `r9term` pinned/enrolled, `rx`/`rexexec`; legacy Noise/CRL/signed users/group masks; per-frame leaf/parent serial+UID recheck and idle CRL watch, hangup on revoke; import uses `export_patterns`/tree checks. **CPU/import opt-in canonical stack:** `cpusrv serve-v2`/`session-v2` + dedicated non-hostowner service profile; `r9-identity-store` witnessed publication (`users`, `users.sig`, membership-only `policy`, `current.crl`, `node.cred`) + `Authorized`; `admission/{listener,live,registry}.rs` live recheck/registry/idle watch; `r9term-desktop --profile-v2`, managed Android `nativeConnectProfile`, `cpu -k 'profile=...'`/`import -k 'profile=...'` via `dial_mesh` segmented terminal; `service=import` exact `root=`. **Mount/export legacy:** `#m/ctl export/mount` in `port/src/mesh.rs` (including fixed default `SEAM_SECRET` seam), `port/src/exportfs.rs` full writable exportfs + RBAC/quota, `port/src/reclaim_batch.rs` host-tested live-swap not wired to `migd`. **Mount/export opt-in canonical:** `export-v2`/`mount-v2` in `port/src/mesh/certified.rs`, `exportfs/certified.rs`, `aead_loop/certified.rs`: one connection, read-only `/usr/<user>` boot subtree (`Tattach/Twalk/Topen read/Tread/Tstat/Tclunk` only), per-frame receipt-equality+CRL freshness `Watch::check`, `rbac.is_none()` (no RBAC/quota), `iseve`/mapped-user restrictions. | **needs implementation** — certified CPU/import and restricted certified export exist under interim names, but: no default production activation/custody; canonical mounted export is a read-only subset of legacy operations and does not enforce unified RBAC/quota; `profile-v2`/`serve-v2`/`session-v2`/`mount-v2`/`export-v2`/`start2`/`r9mesh3` names remain; legacy `export`/`mount` + fixed seam must be removed, and parity scope for writable/arbitrary export must be decided. `rx`/`rexexec` has no canonical path. Live revocation canonical primitives exist for certified sessions; unified policy re-evaluation on live canonical mount/CPU is not complete. | `cpusrv/src/{main,session,certified,client,import,admission/*}.rs`, `port/src/{mesh,mesh/certified,exportfs,exportfs/certified,aead_loop/certified,devmnt,reclaim_batch}.rs`, `port/src/quota_enforcer.rs`, `crypto/src/noise_ik/v2.rs`, `r9-identity-transport`, `meshsession/src/segmented*`, `factotum/src/proto/noise_ik_v2*`, `nettools/src/remote/exec.rs`, `r9term`/Android; `A-ID`, `A-XP`, `A-RBAC`, `A-CLI` | Existing: `cpusrv` lib/e2e (`e2e.rs`, `e2e/admission.rs`, `role_inversion.rs`), `is4-clients.sh`, `gates/mesh/is4-live-a64.sh`, `enrolled_cpusrv.rs`, port `exportfs_rbac_reclaim`, `aead_exportfs`, `aead_lease`, `quota_enforcer`, `reclaim_batch_test`, nettools remote exec tests. New: canonical CPU/import/export/mount fresh-state parity; writable/create/remove/wstat/lease/arbitrary-root parity or owner-approved narrower scope; unified RBAC+quota enforcement on canonical export; live revocation for leaf/parent/UID/issuer/receipt rollback/clock rollback/mid-session/parent rotation; max-size fragments; old formats rejected; `rx`/`rexexec` migrated or explicitly retired; guest/physical venues recorded. |
| **CRL synchronization** | `auth/crlsync` polls `/n/authdom/<dom>/revoked.roar` (or `dom=srcdir`), verifies legacy `R9CR` with `InlineAuthorityDir`/`mesh_ca`, rejects `crl_seq`/epoch rollback, rewrites `/n/dom/<dom>/revoked.roar` in place and re-dates confirmed files for freshness. `services.crlsync` Nix options (`/cfg/r9/revoked.roar` target default). `roadssrv` separate legacy `SignedCrlHeader` CRL publisher/FROST/mirrors. | **needs implementation** — `crlsync` is explicitly legacy-only (`R9CR`, no `R9CRL002` decoder). Canonical `r9-identity-store::Store`/witness publication supports durable canonical CRL updates and receipts, consumed by `serve-v2`/certified export/Factotum Resident, but there is no canonical `crlsync` daemon/CLI, canonical publication mirror/`QTLEASED` propagation, or Nix wiring. | `crlsync/src/*`, `r9-identity-store/src/*` incl. `bin/witness.rs`, `factotum/src/supervise.rs`/`crlview.rs`, `nix/modules/r9/security-mesh.nix`, `r9-nixcfg`, `r9-rebuild/src/agent.rs`, `roadssrv`/`r9-roads` if federation retained; `A-ID`, `A-ISS`, `A-XP`, `A-CFG` | Existing: `crlsync/src/tests.rs` (4 tests); `r9-identity-store` store/witness tests; `enrollsrv/tests/issue_v2.rs` expiry. New: canonical CRL verify/install from canonical authority/witness, rollback/forgery/wrong-domain/old-`R9CR` rejection, confirmed-file freshness, restart/offline fail-closed; expiry-route revocation; integration with certified CPU/export/discovery; Nix parity; old state rejected. |
| **RBAC compile, publish, reload, quota enforcement** | **Role/scope/quota path:** `r9-rbac` `R9RBAC01` (`DecodedPolicy`, `decode_and_verify`, `LegacyGroups64`, u32 UIDs/masks) and quota-bearing `R9RBAC02` (`R9QE0001`, `DecodedPolicyV2`, `decode_and_verify_v2`, v1 compatibility conversion); `domctl rbac` Nix CST mutation/compile/explain/publish of `/n/dom/<dom>/rbac.policy` (emits v1 when default quota table, else quota v2); `port/src/mesh.rs` live `#m/ctl rbac`/`rbac-hex` loader (v2 only) + telemetry filtering; `port/src/exportfs.rs` v1/v2 evaluation + `quota_enforcer`; `fossilsrv` v1-only loader; `chat-rs` `R9RBAC01`; `r9-roads` claim/role bridge; Nix `mesh.rbac`/`security.rbac` (`policySeq` config u32-bounded). **Membership-only path:** full-width `r9-rbac/src/membership*` (`R9GROUP1` directory labels/projections, 192-byte header/label `r9 rbac hdr sig v2\0`), consumed by `r9-identity-store`/certified admission/Factotum Resident; `compile_membership` library/test only, no publication CLI. | **needs implementation** — unified full-width membership + role/scope + quota schema/compiler/evaluator/publisher does not exist; two incompatible `R9RBAC02` layouts plus v1 coexist; certified export/CPU checks membership-only and rejects `rbac.is_some()`, so canonical path lacks roles/ACL/quota; fossil/chat/roads still consume v1/legacy shapes. | `sys/src/lib/r9-rbac/src/{lib,quota,membership*}.rs`, `domctl/src/{rbac_*,main}.rs`, `port/src/{mesh,exportfs,quota_enforcer,forward,reclaim_batch}.rs`, `fossil/src/{rbac,fs}.rs`, `fossilsrv/src/{policy,handler,main}.rs`, `r9-roads/src/lib.rs`, `roadssrv/src/*`, `chat-rs/src/*`, `r9-nixcfg/src/{rbac_quota,schema,emit}.rs`, `tools/{perm-suites,nixcfg-parity}`, gates/fixtures; `A-ID`, `A-RBAC`, `A-XP`, `A-CFG` | Existing: `r9-rbac` lib/membership/quota tests; `domctl/tests/{rbac_domctl_gates,rbac_membership}.rs`; `nixcfg` tests; `tools/nixcfg-parity`; `perm-suites`; `fossil --test rbac`; `port --test exportfs_rbac_reclaim --test quota_enforcer`; `roadssrv` tests; live aarch64 telemetry gate seq 1→2. New: unified policy vectors/offsets/limits; role DAG closure/narrow/guardrail/direct override/provider ceiling/federation/anonymous; quota lattice/join/meet/debt/rebase/open-handle/lease/stateless epoch; full-u64 e2e; canonical-only emission; rejection of `R9RBAC01`, both `R9RBAC02`, `R9QE0001`, `R9GROUP1`, old labels/narrow records/masks; Nix parity; live reload/demotion. |
| **Identity-bearing migration** | General: `migd --serve/--migrate` over classic 9P2000 TCP/plaintext `#p/mem`; `R9PSNAP1` v1/v2/v3; `/proc/<pid>/snap` emits v3 when `principal::for_snapshot` has identity, otherwise v2; `port/src/principal.rs::bind_migrated` structurally decodes `R9LOGIN3` and binds session/process, revokes kill; `check_target` (policy/store/live-login verification) exists but has no production caller; `allowV3Principal` Nix option defaults true but is not consumed at runtime. Certified narrow: `migd --send-v3/--receive-v3` (ARM64 only), `factotum receive-v3`/`restore-v3`/`login-v3`, sealed segmented `r9mesh3` to `/mnt/mig/v3`, Resident migration profile (`migrate` + `cpu_access`), witnessed policy/CRL, `DestinationGrant` one-use burn, image/SID/login/peer checks, source reap before commit, heartbeat; `port/src/principal/resume.rs`. | **needs implementation** — narrow ARM64 certified handoff has real sealed identity/migration state under versioned names, but general `migd` accepts anonymous/v2 snapshots, target restore does not perform current policy/live-login verification, and old identity-block/snapshot formats remain accepted. WP4 task 9 requires identity-bearing state as the only identity path with rejection of anonymous/missing-principal/old/consumed cases. | `port/src/{migration_wire,proc_mig,devproc,principal,principal/resume}.rs`, `aarch64/src/proc_mig.rs`, `x86_64/src/proc_mig.rs`, `factotum/src/{migration,main,login}.rs`, `migd/src/{main,live,engine,os_backend,vfs}.rs`, `migctl/src/*`, `is4live`, `crypto/src/identity/login.rs`, `r9-identity-store`, `nix/modules/r9/security-mesh.nix` (`allowV3Principal`), docs; `A-ID`, `A-XP`, `A-ISS`, `A-CFG` | Existing: `migd/tests/{migration,vfs}.rs`; `port/tests/{migration_wire_test,proc_snap_wire_v2_test,proc_mig_test,reclaim_batch_test}`; `factotum` migration/Resident tests; `is4-live-a64.sh` certified ARM64 run. New: canonical login/migration block + envelope; only identity-bearing state accepted; anonymous/v1/v2/old `R9LOGIN3`/consumed/closed one-use grant rejected; target verifies current witness/policy/CRL/membership/live login before restore; revocation/rotation/restart/clock rollback; canonical CLI names; preserved no-double-execution guarantees; general migration venue and narrow ARM64 venue recorded separately. |
| **Roads federated identity / FROST / pairwise / defederation** *(additional documented workflow)* | `r9-roads` flat 152-byte `MeshCert` leaves, claim/role bridge, legacy `SignedCrlHeader`/mirrors, `roadssrv` library VFS + single-operator CLI (`ca-pub`/`sign-crl`) and FROST publisher; pairwise issuance/revocation host-tested but rejected at ordinary federated ingress; docs state no live multi-domain/FROST/pairwise/QEMU/minimega service directory evidence. | **needs implementation / scope decision** — no full-width canonical Roads path; legacy `MeshCert`/`SignedCrlHeader` conflicts with cutover. Port to canonical credentials/CRL/RBAC or explicitly narrow/retire with owner acknowledgment (pairwise is already not ordinary-ingress-supported; service directory and threshold service records incomplete). | `sys/src/lib/r9-roads/src/lib.rs`, `sys/src/libstd_r9/examples/roadssrv/src/*`, `perm-suites`, `r9-rbac`, `crypto/src/identity*`; `A-RBAC`, `A-ID`, `A-XP` | Existing `roadssrv` tests (28), `perm-suites` federation tests, `fossil`/r9-rbac tests. New: canonical federated credential/CRL/ceiling/UID mapping tests, FROST signature canonical compatibility, explicit pairwise/service-record scope, old `MeshCert`/`SignedCrlHeader` rejection, federation/defederation live venue if claimed. |
| **`rx` / `rexexec` remote execution** *(additional documented workflow)* | `nettools/src/remote/exec.rs` `rx`/`rexexec` on port 17009 using legacy `meshsession::handshake_with`, legacy `NoiseIk`, `LiveCrl`, signed users, `cpu_access` (`0x1`) group, per-frame revocation hangs up active call. | **needs implementation or intentionally unsupported** — no canonical Noise/grant/full-width path and no mention in current canonical CLI/docs; either port to canonical transport/identity/policy or retire with owner acknowledgment. | `sys/src/libstd_r9/examples/nettools/src/remote/exec.rs`, `r9cmdlib` auth, `r9-rbac`/policy group mapping; `A-XP` | Existing: `nettools` `remote::exec` tests (8, host). New: canonical `rx`/`rexexec` fresh-state handshake/revocation/group tests, max fragments, old formats rejected; or explicit retirement test/doc plus owner ack. |

## 3. Guided Raspberry Pi provisioning reconciliation

Source audited: `.planning/desktop-milestone/RASPI4B-GUIDED-MESH-PROVISIONING-PLAN.md`
(status implemented/host-verified 2026-12-23; bare-metal A25–A29 pending), plus
`sys/src/libstd_r9/examples/meshsetup/`, `inst/src/lib.rs`, `r9-rebuild/src/bootstrap.rs`,
`nix/profiles/raspi4b.nix`, and `docs/installer/{README,acceptance,mesh-enrollment-and-r9term}.md`.

### 3.1 Requirements to preserve

| Guided requirement | Disposition |
|---|---|
| Guided Pi first-user flow (default `glenda`/UID 1000, `glenda.r9`, endpoint wireless IPv4 default + `--address/--nic/--wireless/--wired/--port/--domain` overrides, `cpusrv` readiness/next-step help) | **Preserve semantics; port artifacts.** Canonical field widths/IDs and canonical transport required. Defaults should map to canonical domain/principal/GID equivalents rather than legacy masks. |
| Client private keys never leave client; Pi signs only the public key; client zeroizes temporary copies | **Preserve.** Key generation/custody must move to canonical local key/enrollment flow and protected vault/profile storage. |
| Offline-first/no public enrollment service requirement for the default Pi flow; no secrets in Nix/logs/argv/QR text beyond sensitive QR/URI; QR sensitivity warning; SAS confirmation | **Preserve.** The specific frozen `R9QR1`/`r9enroll://v1/` contract is superseded (§3.2), but the offline file-plus-verification-QR/SAS UX and custody rules are retained by canonical enrollment. |
| Persistent `/adm/mesh/<domain>/` state with atomic writes, `0600` secrets / `0644` public, never implicitly rotate CA/PSK/server key; `show`/`verify` non-destructive; `invite` adds clients only; `activate` idempotently restores after reboot; `activate` before `cpusrv` accepts sessions | **Preserve behavior.** Canonical file names/envelopes and state validation change; deployment state is pre-beta and must be re-provisioned (no silent converter). |
| Join domain never retains local `ca.key`; supplies authority-issued node/server/client material, PSK, CRL, signed directory; verifies SAS/groups/domain; project no CA secret | **Preserve.** Must use canonical bundle/credential/directory/CRL artifacts and canonical profile transport; keep no-local-CA invariant and negative checks. |
| `R9VAULT`-sealed first-user/Wi-Fi secrets (never Nix/log/argv/QR) | **Preserve sealing invariant, supersede envelope.** `R9VAULT\n`/version/`r9-vault-v1*` labels are explicitly replaced in WP2; existing vaults do not open after cutover (owner-approved clean break). Wi-Fi secret sealing into the canonical vault must remain. |
| UI/recovery: stale/missing CRL fails closed; restore signed current CRL and `activate`; never bypass; document security boundaries and separate host/composed/bare-metal evidence | **Preserve.** Commands/formats/monotonic CRL semantics update to canonical CRL/publication; hardware A25–A29 remain pending and cannot inherit this evidence. |
| Add second client without rotating/overwriting existing CA/PSK/server/client credentials | **Preserve** under canonical credentials/issuer serial allocation. |

### 3.2 Requirements to supersede

| Conflict with cutover | Canonical disposition |
|---|---|
| Guided plan §3 “Reuse existing `R9QR1` offline bundle and `r9enroll://v1/` URI”; §7 “bundle format is frozen” | **Superseded.** `R9QR1`, `r9enroll://v1/`, `R9EB1`, `R9PP`, legacy `MeshCert` decoders/parsers are retired after cutover. Replace with canonical enrollment file/verification QR/SAS contract from WP0/WP2; no dual decoder, fallback, or legacy URI retry. |
| Guided plan §3/§5 “legacy MeshCert”, public `peers/*.cert`, `users`/`users.sig` (legacy `SignedUsersHeader`), `revoked.roar` (`R9CR`), `/mnt/factotum/ctl` `mesh_ca`/`mesh_id`/`mesh_peer !psk` lines | **Superseded.** Port `meshsetup`/`inst`/`r9-rebuild`/Nix projection to canonical `R9MC`/credential/directory/`R9CRL002`/protected profile/publication artifacts with canonical names/labels; old `/adm/mesh` state and vaults are rejected. |
| Guided plan §3/§6 “Do not force existing certified `profile-v2` agent model onto this flow and do not alter its behavior”; §9 “Changing existing pinned or `profile-v2` protocols” out of scope | **Superseded in naming/behavior.** `profile-v2` is promoted to canonical unversioned protected profile/transport and its wire bytes/CLI change. Legacy pinned mode (`--psk`/`--server-pub` empty certificate) is a legacy fixed-Noise protocol and cannot remain unchanged; provide a canonical equivalent only if required, otherwise explicit owner acknowledgment (§3.5). |
| Guided plan §6 WS-A “using existing `domctl` certificate/CRL builders” and “reuse `domctl invite --mode offline`” | **Superseded implementation path.** Use canonical issuer/credential/enrollment artifacts from WP2; legacy `domctl invite`/`R9QR1` builder is removed after canonical client/server parity. |
| Guided plan §10 evidence tied to `R9QR1`, `R9VAULT v1`, `profile-v2`, legacy `meshsetup` tests | **Superseded evidence.** Re-run host/composed/bare-metal acceptance against canonical artifacts at the new commit; do not transfer legacy evidence. Bare-metal A25–A29 stay pending. |
| Docs/installer claims that guided join supports “completed ticket flow” or offline/online enrollment broadly | **Scope correction, not a new requirement.** `meshsetup join` parses offline `R9QR1` only; `inst::stage_mesh_identity` currently requires an offline bundle and `join_material_dir` to stage a joined identity; only the lower-level `r9-rebuild` bootstrap has token-file/online `EnrollClaim` support. Canonical docs must state the actual supported join routes (and canonical WP2 needs an explicit guided join route for both offline and, if retained, online ticket). |

### 3.3 Canonical migration disposition and sequencing

1. **WP0 contract first:** freeze canonical enrollment URI/file/verification-QR/SAS format,
   canonical labels/limits/custody rules, protected profile/vault envelope, canonical
   identity/CRL/directory/publication formats, and beacon/Noise/RBAC contracts. Do not invent
   replacement literals in `meshsetup`, docs, or tests before WP0 freezes them.
2. **Coordinated port (WP2 task 8), not a dual path:** port `meshsetup` create/invite/verify/
   activate/join, `inst` wizard/staging, `r9-rebuild` bootstrap/staged-join, factotum vault/
   projection, Nix `raspi4b` activation, and desktop/client enrollment as one functional unit.
   Keep the useful UX/persistence/idempotence/atomicity/secret-redaction/negative tests; change
   artifacts/wire names. Do not keep old `R9QR1`/`R9VAULT v1`/`MeshCert` readers or aliases.
3. **Coordinate with active work:** guided plan is untracked active user work and is already
   implemented on `main`; do not overwrite/delete its tests/docs/modules until canonical
   equivalents pass. Preserve its acceptance IDs as the behavioral checklist, updating
   commands/formats/evidence to canonical artifacts.
4. **Persisted state:** pre-beta deployed `/adm/mesh`, factotum vaults, NVRAM-sealed first-user/
   Wi-Fi state, user directories, CRLs, invitations, and profiles are not converted; they are rejected and
   re-provisioned (owner decision 5; WP2 storage break). Document this in the canonical guide.
5. **Evidence split:** regenerate host fixtures and re-run `meshsetup`, `inst`,
   `enrolled_cpusrv`, installer composed checks; QEMU/composed and Pi bare-metal A25–A29 are
   re-run separately once canonical code lands. Keep hardware pending until then.

### 3.4 Files/agents for guided provisioning

- `sys/src/libstd_r9/examples/meshsetup/src/{main,lib,state,provision,runtime,net,cpusrv,fsutil}.rs`
  and `tests/{cli,provisioning}.rs` — `A-CLI`
- `sys/src/libstd_r9/examples/inst/src/{lib,wizard,net_bridge,model}.rs`,
  `inst/tests/{factory_flow,wizard,model_flow}.rs` — `A-CLI`
- `sys/src/libstd_r9/examples/r9-rebuild/src/bootstrap.rs` (`staged_join_identity`,
  genesis join scenarios), `tests/lb2.rs`/factory tests — `A-CLI`
- `nix/profiles/raspi4b.nix` activation order, `nix/pkgs/r9pkgs.nix`,
  `sys/src/lib/r9-nixcfg/src/pkgs.rs`, Nix fixtures — `A-CLI`/`A-CFG`
- `sys/src/libstd_r9/examples/factotum/src/{vault,vault/v2,proto/noise_ik_v2,login}.rs` — `A-ISS`/`A-XP`
- `domctl` canonical issuance/invite, `enroll`/`r9term` canonical client enrollment — `A-ISS`/`A-CLI`
- `docs/installer/{README,mesh-enrollment-and-r9term,acceptance}.md`, `docs/desktop/*` — `A-DOC`

### 3.5 Intentional functionality removal/changes requiring explicit owner acknowledgment

The clean wire/storage break itself is already owner-approved (plan §1). The following
specific functional/UX changes still need to be named in `CANONICAL-MESH-RBAC-CONTRACT.md`
as explicit owner acknowledgments, because they remove or narrow something a current plan or
user workflow relies on:

1. **Legacy pinned desktop login** (`--psk` + `--server-pub`, fresh client key
   + empty `MeshCert`, fixed legacy Noise). Cannot remain unchanged under the canonical
   transport; either implement a canonical static-pinned equivalent or mark it unsupported.
2. **Legacy `R9QR1`/`r9enroll://v1/` frozen guided-bundle protocol and R9VAULT v1 storage.**
   Owner approved rejecting old formats; explicitly acknowledge that existing guided
   `/adm/mesh` state, `mesh.vault`/Wi-Fi vaults, invitations, and desktop/Android profiles
   must be re-provisioned, and that the guided plan’s “no new wire protocol/frozen format”
   guarantee is superseded by canonical enrollment.
3. **`profile-v2` unchanged guarantee.** A24/N34 and the guided guide currently promise
   `profile-v2` behavior stays unchanged; canonical cutover renames it to the canonical
   profile/transport and changes config/CLI/profile material. Owner must acknowledge the
   naming/configuration break and updated acceptance criteria.
4. **Writable/full legacy `#m` mount/export and its policy scope.** Legacy `export`/`mount`
   supports writes/create/remove/wstat, arbitrary trees, leases, and (in `exportfs`) RBAC v1/v2
   quota. Current certified `export-v2`/`mount-v2` is read-only immutable boot-subtree export
   with per-frame revocation but `rbac.is_none()`. WP4 requires completing canonical
   behavior required by this parity matrix; if the owner accepts a narrower read-only
   canonical export instead of parity, those legacy operations are intentionally unsupported
   and must be acknowledged. (Also remove the fixed `SEAM_SECRET` default seam rather than
   carrying it forward.)
5. **`rx`/`rexexec` remote execution** (port 17009 legacy Noise). No canonical implementation
   exists in the current source. Either port to canonical transport/identity/policy or
   explicitly retire; owner acknowledgment required if retired.
6. **Anonymous/unbound process migration.** WP4 task 9 says identity-bearing migration state
   is the only supported identity path and anonymous/missing-principal snapshots are rejected.
   General `migd` currently migrates processes without a bound principal (writes `R9PSNAP1`
   v2) and target restore structurally binds principals without live policy/store checks.
   Rejecting anonymous migration removes that capability; owner acknowledgment needed (or a
   canonical non-anonymous representation must be defined). Narrow ARM64 certified handoff
   remains a separate limited workflow; general `migd` classic 9P2000 TCP/plaintext transport
   is a documented limitation that must not be described as sealed.
7. **Discovery group-admission predicate.** Legacy beacon `req_group:u64`/any-bit-overlap and
   `discover -g` masks cannot map to canonical `IdSet64`; WP0 Hard design problem 2 must choose
   a bounded set, policy digest, single/small fixed list, or remove group admission from
   discovery and authorize only after canonical authentication. Any reduction/change in
   discovery admission semantics requires explicit acknowledgment in the WP0 contract.
8. **Roads federation/FROST/pairwise/defederation and service records.** Current federation
   uses legacy 152-byte flat `MeshCert` and legacy `SignedCrlHeader`; pairwise ingress is
   already rejected, service directory/threshold service records are incomplete. Canonical
   plan lists Roads in scope but does not specify full federation parity. Port to canonical
   credentials/CRL/RBAC or explicitly narrow/retire with owner acknowledgment (including
   whether FROST-signed legacy CRLs and pairwise credentials remain).
9. **Legacy configuration selectors and wide-value limits.** Removal of `vaultVersion`,
   `noiseIkV2`, `offlineV2`, `allowV3Principal`, legacy `groups` bit masks/`groups64`,
   `LegacyGroups64`/`allowed_groups64_ceiling`, narrow numeric/packed principal mappings, and
   u32-bounded `mesh.rbac.policySeq` config is owner-approved in principle by the cutover, but
   the contract should state that existing Nix configs/policy images must be rewritten and
   old `R9RBAC01`/both `R9RBAC02` files rejected; role/scope/quota/DAG semantics themselves
   must be preserved, not simplified.

## 4. Documented user workflows and documentation audit

| Documentation | Documented workflow(s) | Audit note |
|---|---|---|
| `docs/mesh/domains-and-domctl.md` | Legacy `domctl init-ca`/`gen-node`/`issue-cert`/`pack-crl`/`inspect`, delegated chain, `users`, RBAC commands; v2 authority boundaries | Legacy workflow documented end-to-end and backed by host tests. V2 is explicitly opt-in/library-only; update to canonical names/commands and re-verify evidence at WP7. |
| `docs/mesh/discovery-and-enrollment.md` | Legacy beacon/discover/operator example; legacy offline/online invite+claim+PoP+vault; guided desktop/meshsetup; opt-in v2 offline/invite/stage | Accurately distinguishes legacy/v2 and calls v2 non-default. Needs canonical rewrite; guided section embeds legacy `R9QR1`/`meshsetup` examples. |
| `docs/mesh/cpu-service.md` | Legacy `cpusrv`/`cpu`/`import`/`r9term`, admission/revocation, `rx`/`rexexec`; certified `serve-v2` CPU/import and `--profile-v2` | Accurate about opt-in v2 and limitations. Needs canonical command names and parity decision for `rx`/`rexexec` and canonical export/import; add canonical `cpu -k 'profile=...'`/`import -k 'profile=...'` client coverage if retained. |
| `docs/mesh/identity-and-credential-formats.md` | Profiles, bytes, consumer boundaries, v2 limits, certified export read-only limitation | Valuable input to WP0, but its versioned tags/“retain old formats” implications are superseded by plan §4.5. Do not reuse as frozen byte contract; update all names/bytes after WP0/WP1. |
| `docs/mesh/rbac-and-quotas.md` | Legacy v1/quota-v2 formats, role/scope/quota evaluation, compile/publish/reload, live demotion, CRL propagation/defederation | Explicitly notes v1/v2 and membership-only split; must be rewritten to unified canonical format. QTLEASED distribution is described as contract; actual recorded live reload was explicit `#m/ctl`; avoid overstating propagation. |
| `docs/mesh/roads.md` | Roads flat leaves, FROST issuance, PoP/pairwise, ceilings/UID partition, service records, revocation/defederation | Accurate host-evidence/limited-live boundary; must be ported or explicitly scoped against canonical identity/CRL. |
| `docs/installer/mesh-enrollment-and-r9term.md` | Guided `meshsetup`, `r9term-desktop enroll/connect`, pinned/profile-v2, second client, CRL recovery, bare-metal pending | Directly implements guided plan on legacy artifacts; claims pinned/profile-v2 unchanged and R9QR1 v1. Must be rewritten with canonical migration disposition and new commands; current “completed ticket flow” join claim needs correction (see §3.2). |
| `docs/installer/README.md` / `acceptance.md` | Nine-step installer, create/join topology, services incl. `cpusrv`/`crlsync`/`meshsetup`, A22–A29/N27–N34, hardware-pending A25–A31 | Keep acceptance IDs as checklist but update artifact/command expectations; verify/repair acceptance evidence after canonical port. `acceptance.md` references `profile-v2` unchanged and legacy `enroll --name`. |
| `docs/desktop/applications-and-terminal.md`, `tools/r9term/crates/r9term-desktop/README.md` | Three r9term login modes, enrolled profile files, Android Keystore/managed profile | Document current legacy + managed certified paths; update to canonical enrollment/profile names and remove legacy pinned guarantee claims per owner decision. |
| `docs/certified-sessions.md`, `docs/architecture/live-process-migration.md`, `docs/architecture/security.md` | `factotum login-v3`, SID/session/revocation, ARM64 v3 migsum, general `migd` vs certified, plaintext classic 9P limitation | Accurate about separate paths and limits. Rename `login-v3`/`send-v3`/`R9LOGIN3`/v3 terminology as canonical contract requires; `docs/history/events/identity-enrollment-migration.md` must not imply one v3 profile (WP7). |
| `docs/history/events/identity-enrollment-migration.md`, `docs/reference/decisions.md`, `docs/r9-mesh-service-discovery.md` | Historical/decision records; old design pseudocode | Historical/design inputs; WP7 preserves chronology/measurements but removes planning shorthand and superseded wire guidance from current pages. |

Additional observations from the docs/source comparison:

- `docs/installer/mesh-enrollment-and-r9term.md` claims joined domains can use an “offline
  enrollment bundle/URI (or completed ticket flow)”, but `meshsetup join` rejects online
  tickets and `inst::stage_mesh_identity` currently requires an offline bundle plus
  `join_material_dir` to stage joined identity. Lower-level `r9-rebuild` bootstrap has
  token-file/online `EnrollClaim` support; canonical docs/UX must expose one clear, tested
  join path set.
- `docs/desktop/applications-and-terminal.md` cites installer acceptance A33 while
  `acceptance.md` in this baseline lists A22–A31; audit/renumber acceptance references in
  WP7/WP8.
- `docs/mesh/rbac-and-quotas.md` says “QTLEASED distribution” for policy/CRL propagation while
  source has no canonical `QTLEASED` policy distribution wiring; only explicit `#m/ctl rbac`
  live reload and host identity-store flows are present. Do not claim fleet propagation.
- `nix/modules/r9/security-mesh.nix` still exposes `security.factotum.vaultVersion`,
  `noiseIkV2`, `services.enrollsrv.offlineV2`, `services.cpu.migration.allowV3Principal`,
  `mesh.authority.groups` (0..63 bit masks), `mesh.rbac.policySeq` (schema u32-bounded), and
  `security.rbac.membershipPath`; `r9-nixcfg` schema/emit mirrors them. WP2/WP6 must remove
  selectors and make canonical behavior unconditional.

## 5. WP0 contract items / STOP-GATE inputs arising from this audit

- Freeze one canonical contract before production edits: all names/bytes/limits/domains,
  including `R9QR1`->canonical replacement, enrollment file/QR/SAS bounds, protected
  profile/vault envelope, `R9MC`/`R9CRED02`->canonical, `R9CRL002`, `R9US` v2, `IdSet64` magic,
  `MeshBeacon` frame/signing binding/admission model, canonical Noise/grant/segmented RPC/
  raw transport/login/migration envelope, and unified RBAC schema/labels/storage streams.
- Resolve WP0 Hard design problems 1–4 before downstream implementation: beacon signing key
  custody/binding; discovery admission/frame bounds; unified RBAC membership+role/scope+quota
  schema/evaluator; recomputed sizes/fragment budgets.
- Decide canonical export/mount parity scope (read-only boot subtree vs full legacy writable
  export/arbitrary roots/leases/quotas), `rx`/`rexexec`, legacy pinned login, Roads
  federation/FROST/pairwise, and anonymous-process migration disposition; record owner
  acknowledgment for every intentional removal.
- Keep legacy paths until canonical enrollment/client/server/discovery/CPU/import/mount/
  export/CRL/RBAC/migration paths pass parity and negative tests; then delete in WP6 without
  aliases, dual decoders, feature shims, or migration converters.
- Update documented workflow guides and acceptance evidence only after canonical code and
  regenerated fixtures exist; re-run `tests`/live gates and explicitly separate host,
  composed/QEMU, and physical/hardware evidence.
