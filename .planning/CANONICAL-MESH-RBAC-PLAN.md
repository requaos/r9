# Canonical pre-beta mesh, discovery, identity, and RBAC cutover

Date: 2026-12-28  
Status: owner-approved direction; implementation not started  
Audit baseline: `6e8fe628fb0417704bebccdf46eb5da057343e1c`  
Execution model: dependency-gated work packages suitable for a smaller orchestration model

> **2027-01-01 implementation status (06-22/06-24):** the ticketed certified `LIVE_SWAP` path described in the 2026-12-31 addendum is implemented in `sys/src/lib/r9-domstate`, `sys/src/libstd_r9/examples/domstate`, `port/src/reclaim_batch.rs`, `port/src/exportfs.rs`, `port/src/mesh/certified.rs`, `sys/src/libstd_r9/examples/migd/src/{domstate,engine}.rs`, and `factotum/src/proto/migration.rs` (`EXT_MIGRATION_TICKET`, bit 15, exact 385-byte `R9DSMIG\0`, old-source fencing, atomic used-FID move, unchanged lease generations with zero unrelated revokes, no raw capability tokens or secret service records). Host/model evidence is recorded in `06-22-SUMMARY.md` and `06-24-EVIDENCE.md`; the live certified migration venue is skipped/not claimed. All prior execution records and the historical blanket certified-export `LIVE_SWAP` rejection remain factual for their dated scope and are not rewritten.

## 1. Purpose and owner decisions

Replace the parallel legacy/improved mesh and RBAC implementations with one canonical pre-beta implementation. Rename `MeshBeaconV1` to `MeshBeacon`, promote the improved identity/enrollment/Noise and quota/full-width RBAC work, and make the canonical documentation explain the resulting system without depending on project-planning shorthand.

The owner has explicitly decided all of the following:

1. `MeshBeaconV1` becomes `MeshBeacon`; there is no versioned Rust alias.
2. The improved mesh and RBAC implementations are the intended canonical implementations, not optional v2 profiles.
3. This is a clean pre-beta break. Do not support previous implementations.
4. Rename wire identifiers too. This includes applicable magics, version fields, URI schemes, storage envelopes, and signature/MAC/hash domain separators.
5. Old legacy encodings and the current interim v2/v3-named encodings are rejected after cutover. There is no dual decoder, auto-detection, conversion, anonymous downgrade, low-mask substitution, or legacy retry.
6. The canonical wiki must explain each point directly. Planning documents may remain as descriptive supporting links, but Phase/Track/Plan/requirement shorthand must not substitute for an explanation.

These decisions supersede contrary compatibility guidance in older design and execution records. Do not reinterpret them as a request to preserve current wire bytes.

## 2. Required end state

At completion:

- `MeshBeacon` is the only beacon type and the canonical beacon codec is the only accepted beacon encoding.
- Mesh credentials, revocation, enrollment, Noise, grants, vaults, and identity-bearing migration state each have one canonical production implementation.
- RBAC has one unified full-width membership + role/scope + quota policy model and one accepted policy encoding.
- Public Rust APIs, modules, Cargo features, CLI verbs/options, Factotum RPCs, Nix options, file formats, and documentation use canonical unversioned names.
- No production decoder accepts either the old legacy formats or the interim formats being renamed in this work.
- Old identifiers occur only in historical records and deliberate rejection tests.
- Canonical wiki pages match the final source, newly regenerated vectors, and newly obtained evidence.
- The documentation wiki stands on its own without planning jargon.
- Current evidence claims come from tests against the new implementation, not inherited legacy results.

## 3. Non-goals and scope guards

Do not sweep unrelated versioning into this work:

- Plan 9 and `p9any` negotiation.
- Noise pattern notation such as `Noise_IKpsk2`; `psk2` is not a mesh profile version.
- QR ISO versions, VirtIO versions, Argon2 `V0x13`, and Mermaid `stateDiagram-v2`.
- Telemetry formats such as R9MS/R9CS/R9CF, except where a page mentions an in-scope RBAC policy tag.
- Operational phase concepts such as audio phase error or algorithm stages.
- Policy, CRL, lease, and session generation counters. A policy sequence changing from 1 to 2 is not a wire-format migration.
- General migration snapshot versioning, except the identity-bearing snapshot and identity selection explicitly covered by this cutover.
- Cleartext 9P containment and `RFNOLEGACY`; the word `legacy` there is a separate security concept.

Do not edit generated files, `target/`, vendored sources, or historical planning records to make searches look clean. Do not rewrite old measurements or transfer legacy evidence to the new formats.

## 4. Current-state findings that must guide execution

### 4.1 There is no existing `MeshBeacon`

The active type is `MeshBeaconV1` in `sys/src/libstd_r9/examples/beacon/src/lib.rs`. There is no `MeshBeacon` alias and no active `MeshBeaconV2`/`R9MSH2` implementation. `DiscoveryBeaconV2`/`R9DSC2` exists only in historical design material.

The current beacon:

- signs `R9MSH1`, version 1, a 144-byte TBS body plus a 64-byte signature;
- uses a fixed 208-byte frame;
- carries `req_group:u64` and `cert_serial:u32`;
- verifies through legacy `MeshCert`, `RoaringCrl`, bare serial/UID revocation, and legacy `mesh_id`/`mesh_peer` keys;
- is followed by a legacy fixed-size Noise exchange in `discover`.

A source-only rename is small, but it does not achieve canonical mesh identity.

### 4.2 The improved mesh paths are still opt-in and incomplete as a full replacement

Current source still contains parallel legacy and improved paths:

- `crypto::cert` and fixed-size `crypto::noise_ik` versus `crypto::identity` and `crypto::noise_ik::v2`;
- `invite` versus feature-gated `invite-v2`;
- legacy enrollment versus `stage-v2` and `r9-enroll-v2`;
- legacy Factotum RPC versus segmented `start2`;
- legacy CPU listeners versus `serve-v2`/`session-v2` and `--profile-v2`;
- legacy kernel `export`/`mount` versus `export-v2`/`mount-v2`;
- legacy desktop/Android enrollment versus certified profiles.

There is no default canonical enrollment-serving route, improved issuance is primarily exposed through libraries/features, ordinary desktop/Android enrollment still consumes `R9QR1`/`R9EB1`, and current guest discovery/RBAC gates predominantly generate legacy identities.

Several Nix options already default to `v2`/`true`. Do not mistake those defaults for a complete runtime cutover.

### 4.3 The two current `R9RBAC02` formats are incompatible

The quota-bearing implementation and membership implementation share the same magic but not a common wire contract:

| Property | Quota-bearing implementation | Membership implementation |
|---|---|---|
| Header | 160 bytes | 192 bytes |
| Identity | Narrow `u32` IDs and masks | Full-width IDs and `SetRef`s |
| Body digest | Labelled `"r9 rbac body v1"` | Raw BLAKE3 body digest |
| Signature label | `"r9 rbac hdr sig"` | `"r9 rbac hdr sig v2\0"` |
| Principal record | 24 bytes | 40 bytes |
| Claim record | 16 bytes | 24 bytes |

They cannot be combined by renaming a decoder or accepting both magics. A new unified schema, compiler, evaluator, and vector set is required.

### 4.4 The active guided-provisioning work conflicts with the new direction

`.planning/desktop-milestone/RASPI4B-GUIDED-MESH-PROVISIONING-PLAN.md` is untracked active user work at the time of this plan. It explicitly builds on `R9QR1`, `r9enroll://v1/`, legacy `MeshCert`, and preservation of pinned/profile-v2 modes.

Do not overwrite, delete, or silently invalidate that work. Before enrollment/client implementation begins, reconcile it with this owner-approved cutover:

- preserve the useful guided UX, custody, persistence, and activation requirements;
- port the flow to canonical enrollment and identity;
- remove the now-superseded requirement to keep legacy protocols unchanged;
- coordinate with any active implementation branch before deleting shared legacy modules.

### 4.5 Existing target documents are inputs, not frozen byte contracts for this work

`.planning/desktop-milestone/IDENTITY-WIRE.md` contains valuable full-width identity, RBAC, enrollment, and transport semantics. Its versioned tags and any instruction to retain old formats for diagnostics are superseded by this plan. Use its security and identity semantics, but freeze new unversioned bytes under Work Package 0 rather than copying its current magic/version strings.

`ds/IDSET64.md`, current Rust source, and explicit tests are the authoritative starting points for current behavior. Older wiki prose and design documents are not authority for the new bytes.

## 5. Execution protocol for the orchestrator

1. Work in an isolated worktree. Inspect `git status` before every work package and do not overwrite unrelated user changes.
2. Execute work packages in dependency order. Do not start downstream byte consumers while upstream names or layouts remain undecided.
3. Treat every **STOP GATE** as mandatory. A smaller orchestration model must not improvise answers to the listed design questions.
4. Read current source before editing. Line numbers in this plan are audit locations, not stable editing instructions.
5. Keep each landed commit buildable. If an API change requires coordinated consumers, include those consumers in the same change rather than adding a runtime compatibility layer.
6. Do not add public aliases, feature-selection shims, or dual readers, even as a supposed final compatibility convenience.
7. Regenerate persisted fixtures from canonical generators. Do not hand-edit signed bytes and do not write migration converters for test state.
8. Run focused tests for every work package and record commands, results, skipped venues, and limitations in an execution summary.
9. Do not mark a checkbox complete merely because code was written. Completion requires the stated exit gate.
10. If a required change deviates from the frozen canonical contract, stop and update the contract plus all downstream impact analysis before proceeding.
11. Update current planning requirements/state when execution records require it, but never rewrite historical plans or evidence to appear current.
12. Do not push without owner approval. Commit messages must not contain AI attribution.

Suggested execution artifacts:

- `.planning/CANONICAL-MESH-RBAC-CONTRACT.md`: frozen names, bytes, limits, trust/custody decisions, and rejected formats from WP0.
- `.planning/CANONICAL-MESH-RBAC-EXECUTION.md`: append-only commands, results, deviations, venue boundaries, and completion evidence.

## 6. Dependency graph

```text
WP0 canonical contract and active-work reconciliation
  |
  +--> WP1 identity set, credential, directory, and revocation foundations
          |
          +--> WP2 issuer, persisted state, enrollment, and clients
          |
          +--> WP3 unified full-width RBAC
          |
          +--> WP4 canonical Noise, grants, transport, Factotum, mount/export
                  |
                  +--> WP5 MeshBeacon and discovery
                          |
                          +--> WP6 deletion, configuration, and no-compatibility audit
                                  |
                                  +--> WP7 wiki and implementation-tour rewrite
                                          |
                                          +--> WP8 final verification and publication review
```

WP2 and WP3 may proceed in parallel after WP1 only if their file scopes and generated fixtures do not overlap. WP4 depends on both WP2 and WP3: it consumes canonical protected profiles, full-width identities, and effective policy. WP5 must not begin before the canonical Noise and credential profile it will use exists.

---

# Work Package 0 — Freeze the canonical contracts and resolve design unknowns

Depends on: nothing  
Required before any production-code change: yes

## Objective

Produce one implementation-ready contract so downstream work is mechanical rather than an open-ended protocol design exercise.

## Required contract sections

### A. Naming matrix

Create a row for every affected surface:

```text
concept | old Rust/API/CLI name | canonical Rust/API/CLI name |
old wire/storage identifier | canonical identifier | old domain label |
canonical domain label | size/offset impact | fixtures to regenerate |
old-format rejection test
```

Include at least:

- `MeshBeaconV1`, `R9MSH1`, beacon version, and beacon signature label;
- `R9MC` version byte, `R9CRED02`, `R9IDSET1`, `R9CRL002`, `R9US` version byte;
- `R9GRANT2`, `r9mesh3`, `start2`, and `R9LOGIN3`;
- `R9ENROL2`, `R9QR2`, `r9enroll://v2/`, `R9POP002`, and issuance approval labels;
- legacy `R9QR1`, `r9enroll://v1/`, `R9EB1`, `R9PP`, and associated labels;
- `R9RBAC01`, both incompatible `R9RBAC02` formats, `R9QE0001`, `R9GROUP1`, and RBAC scope/body/header labels;
- vault, publication, witness, issuer-ledger, claim, and expiry storage identifiers listed in Appendix A;
- CPU clone and Roads activation tags if their canonical surfaces are changed; document these as independent protocol namespaces, not identity versions;
- identity-bearing snapshot selection and any required snapshot envelope change, without sweeping unrelated migration formats into scope.

Use fixed-width unversioned magic where useful. NUL padding is acceptable to preserve a fixed field width, but must be specified exactly. Do not improvise different spellings in separate crates.

### B. Version-field rule

For every current version field choose one:

- remove it and define the new packed layout; or
- replace it with reserved-zero bytes and require zero on decode.

Document all resulting offsets and lengths. Do not leave a writable version field that readers ignore. A canonical magic plus an accepted legacy version value is still compatibility support and is forbidden.

### C. Central constants and domain labels

Specify one owning module for each magic, length, and domain label. Avoid the current duplication of beacon and RBAC constants across crates. Domain labels remain domain-separated by purpose even after removing version suffixes; do not collapse certificate, CRL, grant, enrollment, PoP, issuance, RBAC, and witness labels into one string.

Already-unversioned labels such as `r9 mesh groups\0`, `r9 mesh node id`, `r9 mesh authdom`, `r9 mesh auth key`, `r9 noise aead`, and `9P2000.aead/factotum` may remain when their semantics are unchanged.

### D. Explicit rejection list

List every old encoding family and the test that proves rejection. Include old magic, old version values, old signature labels, old URI prefixes, and old storage envelopes. Negative tests may contain old constants locally; production decoders must not.

## Hard design problem 1: canonical beacon signing and credential binding

The current improved node credential binds an X25519 transport key, while beacon authentication requires Ed25519. The current improved vault/profile does not provision a separate beacon signing secret.

The contract must answer:

1. Does the canonical node certificate gain an Ed25519 beacon signing public key, or does a separate authority-signed binding associate that key with the node credential?
2. Where is the private signing key generated and stored, and how does Factotum authorize `mesh_beacon_sign` without exposing it?
3. How does the signer prove possession without deriving Ed25519 from X25519 or reusing unrelated key material?
4. How does a verifier obtain the exact credential/binding, root pin, current CRL, and expected domain before trusting a beacon?
5. How do signing-key rotation, credential renewal, issuer rotation, and revocation affect beacon verification and cached peers?
6. Does beacon revocation use the complete `(domain, issuer_id, serial)` certificate reference, and how are both leaf and parent references rechecked where applicable?
7. What happens to an already authenticated service channel when the beacon signing key or credential changes?

**STOP GATE:** do not widen `cert_serial` or add an unsigned Ed25519 public key to the beacon and call the result canonical. The key must be bound through the canonical trust chain.

## Hard design problem 2: discovery admission and frame bounds

The current `req_group:u64` mask cannot represent canonical `IdSet64` membership. A variable set also cannot fit the existing fixed 208-byte frame.

Choose and specify one model:

- a bounded variable-length beacon carrying a canonical group set;
- a bounded service-policy identifier/digest with admission resolved from separately authenticated policy;
- a single explicit required group or small fixed list if that is the intended operator model; or
- removal of group admission from discovery, with service authorization performed only after canonical authentication.

Whichever model is chosen, specify:

- full certificate-reference representation;
- exact encoding and maximum frame size;
- UDP, overlay, relay, and receive-buffer limits;
- behavior when a valid credential has an oversized or noncanonical set;
- whether class/instance, hop limit, nonce, epoch, address family, and health timings remain unchanged;
- whether the frame remains fixed-size or becomes bounded variable-length;
- relay duplicate suppression and which exact bytes are signed and re-emitted;
- `discover` and `migctl` filtering semantics using full-width identities and sets.

Do not preserve the mask by truncating, hashing, or packing group IDs. Do not rely on IP fragmentation without explicitly accepting and testing that design.

## Hard design problem 3: unified RBAC schema and evaluation

Freeze one schema that combines the current membership model with role/scope authorization and quotas.

The contract must define:

- header size, signature coverage, body-digest coverage, section order, and arena layout;
- canonical `Principal`, `Uid`, `Gid`, `CertificateRef`, `SetRef`, provider, claim, scope, role-rule, principal, quota-profile, and quota-binding records;
- explicit anonymous representation; no `u32::MAX`/`u64::MAX` sentinel;
- full-`u64` policy sequence and text-safe configuration boundaries;
- explicit foreign-principal mapping; no packed `(slot << 32) | uid` comparisons;
- sorted uniqueness using tuples rather than lossy numeric packing;
- replacement for `LegacyGroups64` and `allowed_groups64_ceiling`;
- group-to-role claims using GIDs and set references;
- full-width quota override identity keys;
- cumulative arena and repeated-`SetRef` decode budgets;
- canonical group-name directory labels and how `import` resolves to a GID;
- preservation of role-DAG closure, narrowing, guardrail-deny, direct override, provider ceiling, and quota lattice semantics;
- scoped stateless epochs, lease demotion, open-handle re-evaluation, and debt rebasing under the new policy identity model.

The current membership arena layout is explicitly provisional. WP0 must finish that design rather than treating the existing writer as a frozen contract.

**STOP GATE:** WP3 cannot begin until one byte schema and one evaluation model cover membership, role/scope authorization, and quotas.

## Hard design problem 4: size and fragmentation recalculation

Changing set, credential, grant, enrollment, or login layouts changes all enclosing maxima and fragment counts.

The contract must recompute:

- direct/delegated credential min/max sizes;
- Noise Msg1, Msg2, ClientDone, and ServerDone bounds;
- Factotum RPC payload and maximum fragment counts;
- enrollment bundle and QR/raw URI bounds;
- CRL total and aggregate set budgets;
- login/migration identity-block bounds;
- beacon bounds;
- RBAC image and arena budgets.

The current values—such as Msg1 131,744 bytes, Msg2 65,744 bytes, ServerDone 197,360 bytes, and 33/17/50 maximum fragments—are baseline examples, not values to preserve automatically.

Require checked arithmetic before allocation, independent per-set and aggregate budgets, no unbounded kernel-stack buffers, and no shrinking a valid set to fit transport.

## Active-work and functionality parity gate

Produce a workflow matrix for:

- authority issuance and rotation;
- online and offline enrollment;
- desktop and Android enrollment/persistence;
- guided Raspberry Pi setup and reactivation;
- service discovery, health, roaming, and revocation;
- CPU/import, mount/export, and live revocation;
- CRL synchronization;
- RBAC compile/publish/reload and quota enforcement;
- identity-bearing migration.

For every currently documented supported workflow, mark whether the canonical path is complete, needs implementation, or will intentionally become unsupported. The recommended default is to implement parity before deleting legacy code. Any intentional functionality removal needs explicit owner acknowledgment in the contract.

## WP0 exit gate

- [x] `CANONICAL-MESH-RBAC-CONTRACT.md` contains all required names, bytes, limits, custody rules, and rejection cases.
- [x] Beacon signing, verifier trust, admission, and frame-bound questions are resolved.
- [x] Unified RBAC schema and evaluator semantics are resolved.
- [x] All enclosing size and fragment calculations are regenerated.
- [x] Guided-provisioning active work has a canonical migration disposition.
- [x] Supported-workflow parity decisions are explicit.
- [x] No production code has been changed to speculative names or layouts. (WP0 completed before WP1 production edits; evidence in EXECUTION.md.)

---

# Work Package 1 — Identity set, credential, directory, and revocation foundations

Depends on: WP0

## Objective

Implement the canonical full-width identity foundations and their exact negative vectors before migrating enrollment, Noise, or discovery.

## Main implementation areas

- `ds/src/roaring/idset64/wire.rs`
- `ds/IDSET64.md`
- `ds/vectors/idset64.rs`
- `crypto/src/identity.rs`
- `crypto/src/identity/credential.rs`
- `crypto/src/identity/directory.rs`
- `crypto/src/identity/revocation.rs`
- `crypto/src/identity/login.rs`
- `crypto/src/cert.rs` and `crypto/src/noise_ik.rs` only to preserve/extract shared cryptographic helpers while retiring legacy protocols
- `crypto/tests/identity*`, `crypto/tests/idset64_vectors.rs`, and `crypto/tests/identity_directory.rs`

## Tasks

1. Change the canonical set magic and update the set contract and independent vectors.
2. Update certificate, bundled credential, detached directory, CRL, and login encodings according to WP0.
3. Remove version fields or enforce their reserved-zero replacements exactly.
4. Update certificate/CRL/directory/login signature or digest labels centrally.
5. Preserve full-width `Uid`, `Serial`, `KeyId`, `Gid`, `Domain`, `NodeId`, `IssuerId`, `Principal`, and `CertificateRef` semantics.
6. Preserve granted-versus-effective group separation and independently pinned trust requirements.
7. Recompute credential, CRL, login, and aggregate limits from the new layouts.
8. Separate shared Ed25519, X25519, hash, and derivation helpers from legacy `MeshCert`/fixed Noise protocol code. Do not delete shared primitives merely because they currently live in `cert.rs` or `noise_ik.rs`.
9. Regenerate every exact hash, byte vector, fixed-offset tamper case, and commitment affected by the set magic change.
10. Add rejection tests for legacy 152-byte `MeshCert`, legacy `R9CR`, current interim credential/set/CRL/directory/login encodings, old version bytes, and old signature labels.

## Difficult ripple effect to handle explicitly

Changing `R9IDSET1` is not isolated to the set decoder. The exact set bytes feed:

- granted-group commitments in certificates;
- effective-group commitments in grants and login blocks;
- CRL body bytes and digest;
- RBAC `SetRef` targets and signed arena bytes;
- enrollment sizes and hashes;
- Noise transport fragment budgets;
- golden group commitments and signed credentials.

Do not update only `ds/vectors/idset64.rs` and assume identity vectors are unaffected. Regenerate every dependent signed object in dependency order.

## WP1 focused verification

```sh
cargo test -p ds --test idset64
cargo test -p crypto --test identity
cargo test -p crypto --test identity_directory
cargo test -p crypto --test identity_envelopes
cargo test -p crypto --test idset64_vectors
```

## WP1 exit gate

- [x] Canonical set/credential/directory/CRL/login codecs and contracts agree byte for byte.
- [x] All dependent vectors and commitments are regenerated (WP1 suites; downstream fixture regeneration tracked in WP2–WP5).
- [x] Legacy and interim formats fail explicitly, including old signature labels.
- [x] Full-width identity and trust semantics remain intact.
- [x] No production caller needs a legacy decoder to compile or pass these suites.

---

# Work Package 2 — Issuer, persisted state, enrollment, and clients

Depends on: WP1  
May run parallel with WP3 only with disjoint write scopes

## Objective

Make canonical issuance, enrollment, protected storage, and desktop/Android clients complete enough to replace legacy onboarding.

## Main implementation areas

- `sys/src/lib/r9-issuer/`
- `sys/src/lib/r9-identity-store/`
- `sys/src/libstd_r9/examples/domctl/`
- `sys/src/libstd_r9/examples/enroll/` including the current `v2` subcrate
- `sys/src/libstd_r9/examples/enrollsrv/`
- `sys/src/libstd_r9/examples/factotum/src/vault*`
- `sys/src/libstd_r9/examples/meshsetup/`
- `sys/src/libstd_r9/examples/crlsync/`
- `tools/r9term/crates/r9term-proto/`
- `tools/r9term/crates/r9term-desktop/`
- `tools/r9term/crates/r9term-android-ffi/`
- Android enrollment/profile Kotlin code
- Nix guided-provisioning and image fixtures

## Tasks

1. Rename issuer ledger, publication streams, witness receipts, durable claims, expiry routes/batches, and vault envelopes/labels according to WP0.
2. Make improved issuance/invitation/staging modules and dependencies unconditional.
3. Rename the `r9-enroll-v2` package and remove `pub use ... as v2`, `invite-v2`, `issue-v2`, `offlineV2`, and related feature selection.
4. Expose canonical `invite`, `stage`, `issue`, and enrollment-serving flows. Implement the default claim/serving route; a host-side library alone is insufficient.
5. Replace canonical and legacy QR/bundle/PoP formats with the new enrollment contract, including offline file-plus-verification-QR behavior.
6. Keep private-key custody rules: private material is generated and retained locally, public companions are verified by exact digest, and mismatched/cancelled imports leave existing identities intact.
7. Migrate desktop and Android URI scanning, enrollment parsing, profile persistence, session setup, and displayed enrollment text together.
8. Reconcile and port guided `meshsetup` creation, invitation, verification, and idempotent activation to canonical artifacts.
9. Replace `mesh_id_v2` protected payloads with canonical `mesh_id`; accept no legacy or `_v2` alternate payload.
10. Regenerate committed test vaults, credentials, CRLs, directories, issuer state, publication state, claims, and enrollment bundles from canonical generators.
11. Remove legacy QR/bundle/PoP production parsers after canonical client and server paths pass.

## Storage formats requiring coordinated replacement

- `R9VAULT\n`, its version, and `r9-vault-v1*` labels in Factotum vault code;
- `key proto=mesh_id_v2` protected payloads and digest-named credential companions;
- `R9PAIR01`, `R9LIST01`, `R9WIT001` publication streams;
- `R9ACK002` and the publication-witness signature label;
- `R9ISSU01` issuer ledger;
- `R9CLAIM2` and enrollment-state binding label;
- `R9EXPR02` and expiry-slot binding label.

These are persisted-state breaks. Do not open old state, convert it silently, reset a missing issuer ledger to zero, or preserve a legacy reader for recovery. Regenerate test state and document that deployed pre-beta state must be re-provisioned.

## Client cutover warning

Deleting legacy enrollment before migrating these paths would remove working functionality:

- `r9term-proto/src/qr_enroll.rs`;
- desktop `enroll.rs`, `session.rs`, and CLI profile selection;
- Android FFI enrollment/session/QR decoding;
- Android `EnrollmentCoordinator.kt`, `QrEnrollmentScreen.kt`, and profile selection in `MainActivity.kt`.

Migrate them as one functional unit and test both fresh enrollment and reconnect from persisted canonical profiles.

## WP2 focused verification

```sh
cargo test --manifest-path sys/src/lib/r9-issuer/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-identity-store/Cargo.toml --all-features
cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/enroll/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/enrollsrv/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/meshsetup/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/crlsync/Cargo.toml
cargo test --manifest-path tools/r9term/Cargo.toml --workspace
```

After feature removal, these commands must exercise formerly gated code by default.

Also test:

- canonical online and offline enrollment from empty state;
- desktop fresh enrollment, reconnect, restart, and wrong/altered invitation rejection;
- Android URI decode, canonical profile persistence, and reconnect;
- guided setup, additional invite, verify, reboot/activate, and no implicit key rotation;
- restart/rotation/expiry/revocation and durable ledger behavior;
- rejection of old vaults, ledgers, enrollment files, QR URIs, and protected payloads.

## WP2 exit gate

- [x] Canonical enrollment is a default end-to-end flow, not an opt-in library.
- [x] Desktop and Android workflows no longer require legacy artifacts.
- [x] Guided provisioning has a canonical implementation plan or implementation consistent with the active owner-approved branch.
- [x] Persisted fixtures are regenerated and old state is rejected.
- [x] No secret appears in Nix, process arguments, logs, documentation, or transferable public companions.

---

# Work Package 3 — Unified full-width RBAC

Depends on: WP1  
May run parallel with WP2 only with disjoint write scopes  
Required before WP4 completion: yes

## Objective

Replace both current RBAC families and the legacy v1 format with one full-width canonical policy, compiler, evaluator, and publisher.

## Main implementation areas

- `sys/src/lib/r9-rbac/src/lib.rs`
- `sys/src/lib/r9-rbac/src/quota.rs`
- `sys/src/lib/r9-rbac/src/membership*`
- `sys/src/lib/r9-rbac/tests/`
- `sys/src/libstd_r9/examples/domctl/src/rbac_*.rs`
- `port/src/exportfs.rs`
- `port/src/mesh.rs`
- `port/src/quota_enforcer.rs`
- `port/src/forward.rs`
- `port/src/reclaim_batch.rs`
- `fossil/src/rbac.rs`
- `sys/src/lib/r9-roads/src/lib.rs`
- `sys/src/libstd_r9/examples/fossilsrv/`
- `sys/src/libstd_r9/examples/chat-rs/`
- `tools/perm-suites/`
- `sys/src/lib/r9-nixcfg/src/rbac_quota.rs` and related schema/emit code
- RBAC Nix and live-gate fixtures

## Tasks

1. Implement the WP0 unified header, section order, records, arena, body digest, and signature rule.
2. Replace narrow UIDs, masks, and anonymous/federated numeric sentinels with full-width typed identities and explicit principals.
3. Replace `LegacyGroups64` and group-mask provider ceilings with canonical set membership and ceilings.
4. Merge membership, foreign projection, role/scope grants, direct overrides, guardrails, quotas, and directory labels into one policy image.
5. Widen quota-binding principal keys and preserve quota composition, debt ownership, rebase, commit/cancel, and anonymous fairness semantics.
6. Preserve full-`u64` policy sequences end to end, including Nix/JSON/string boundaries.
7. Make `encode_signed_policy` and `decode_and_verify` the only public codec APIs and return canonical `DecodedPolicy` types.
8. Remove `DecodedPolicyV2`, `decode_and_verify_v2`, `encode_signed_policy_v2`, `allow_v2`, `default_v1`, `rbac_v1_policy`, and default legacy-format emission.
9. Always emit canonical policy, including when quotas contain only default profiles.
10. Migrate `domctl` compile/mutate/explain/publish, kernel live load and stats, export quota enforcement, Fossil, Roads, chat, and permission fixtures.
11. Regenerate deterministic images, exact section-offset tests, signature tests, negative fixtures, and Nix parity fixtures.
12. Add rejection tests for `R9RBAC01`, both current incompatible `R9RBAC02` layouts, old quota extension tags, old body/signature labels, narrow records, and mask-based policies.

## Evaluation semantics that must not be lost in the rewrite

The unified evaluator must retain and test:

- compile-time role-DAG closure and cycle/unknown-parent rejection;
- role grant union, narrowing, and guardrail-deny behavior;
- direct user allow/deny precedence and final provider permission ceiling;
- inherited and replacement scope behavior;
- explicit origin versus serving-domain policy for federated users;
- quota role join, scope/default/override/guardrail/provider/anonymous meet order;
- debt keyed by verified owner rather than quota ID;
- open-handle re-evaluation and deferred-operation cancellation after policy changes;
- targeted lease revocation and scoped stateless-epoch invalidation;
- full-`u64` policy comparison across `2^32` boundaries.

Do not simplify these semantics merely to make the two old layouts easier to merge.

## WP3 focused verification

```sh
cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo test --manifest-path tools/perm-suites/Cargo.toml
cargo test -p fossil --test rbac
cargo test -p port --test exportfs_rbac_reclaim
```

## WP3 exit gate

- [x] Exactly one canonical RBAC encoder/decoder and policy schema exist.
- [x] Membership, role/scope authorization, federation, and quotas interoperate using full-width identities.
- [x] All policy consumers use the canonical decoder; `fossilsrv` no longer uses a v1-only path.
- [x] Default and custom quotas always produce canonical policy.
- [x] Old RBAC formats and labels fail closed.
- [x] Nix and Rust schema/emitter parity passes with full-width values.

---

# Work Package 4 — Canonical Noise, grants, transport, Factotum, and mount/export

Depends on: WP2 and WP3

## Objective

Promote the improved Noise/grant/segmented transport stack to the root APIs and make certified mount/export and CPU services the only paths.

## Main implementation areas

- `crypto/src/noise_ik.rs` and `crypto/src/noise_ik/v2.rs`
- `sys/src/lib/r9-identity-transport/src/segments.rs`
- `sys/src/libstd_r9/examples/factotum/src/proto/noise_ik*`
- `sys/src/libstd_r9/examples/factotum/src/rpc.rs`, `fs.rs`, and resident profiles
- `sys/src/libstd_r9/examples/meshsession/`
- `sys/src/libstd_r9/examples/cpusrv/`
- `port/src/devmnt.rs`, `port/src/mesh*`, `port/src/aead_loop/`, and `port/src/exportfs*`
- identity-bearing migration code in `port/src/migration_wire.rs`, `port/src/proc_mig.rs`, `port/src/devproc.rs`, and Factotum migration code
- terminal session consumers

## Tasks

1. Move the improved Noise API to `crypto::noise_ik` while retaining shared `Dh25519`, `X25519`, `SymmetricState`, node-ID, and AEAD helpers.
2. Replace grant magic/token labels and regenerate Msg1/Msg2/Done vectors and bounds.
3. Replace raw transport magic and `start2`; make bounded segmented RPC canonical.
4. Update ServerDone parsing and grant/credential tags in `r9-identity-transport`.
5. Remove fixed legacy Msg1/Msg2, `ClientAuthPayload`, `CapGrant`, `r9mesh1`/`r9mesh2`, and legacy Factotum Noise decoders.
6. Make resident protected profiles canonical and remove the old mesh-keyring Noise path.
7. Replace `serve-v2`, `session-v2`, `mount-v2`, `export-v2`, and `--profile-v2` with canonical `serve`, `session`, `mount`, `export`, and profile configuration. Do not retain aliases.
8. Complete canonical export/mount behavior required by the WP0 parity matrix; do not assume the current restricted certified export covers every legacy operation.
9. Make identity-bearing migration state the only supported identity path. Reject anonymous, missing-principal, old identity-block, and consumed/closed one-use grant cases without legacy retry.
10. Update desktop, Android, CPU/import, and kernel clients to the canonical transport and result types.

## Fragmentation and authentication invariants

- Keep plain handshake framing distinct from sealed data framing.
- Include transport framing in the transcript as specified.
- Require complete messages before authentication decisions.
- Reject gaps, overlaps, restarts, excess bytes, phase changes mid-message, and incomplete final results.
- Discard incomplete state on clunk, abort, or timeout.
- Preserve the 4096-byte Factotum RPC boundary unless WP0 explicitly changes it.
- Return the full canonical grant and exact peer credential where live revocation needs parent identity.
- Verify the shared capability token agrees with the grant.
- Do not increase one fixed array while leaving single offset-zero auth writes elsewhere.

## WP4 focused verification

```sh
cargo test -p crypto --test noise_ik
cargo test --manifest-path sys/src/lib/r9-identity-transport/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/meshsession/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml
cargo test -p port --test proc_snap_wire_v2_test
cargo test -p port --test proc_mig_test
cargo test --manifest-path tools/r9term/Cargo.toml --workspace
```

## WP4 exit gate

- [x] Only canonical Noise, grants, raw/9P/Factotum transport, and protected profiles remain.
- [ ] Canonical mount/export and CPU/import satisfy the approved workflow parity scope.
- [x] Maximum-size and fragmented messages pass with regenerated bounds.
- [x] Legacy and interim transport/grant encodings fail without fallback.
- [x] Migration refuses missing/old/anonymous identity rather than restoring an unaccountable principal.

---

# Work Package 5 — `MeshBeacon` and canonical discovery

Depends on: WP4 and the WP0 beacon design

## Objective

Implement the final `MeshBeacon` type, wire contract, signing/verification flow, canonical service dial, and full-width descriptor consumers.

## Source inventory

### Beacon core and executable

- `sys/src/libstd_r9/examples/beacon/src/lib.rs`
  - wire constants, `WireError`, `MeshBeaconV1`, `Default`, codec, `Signer`, `Cycle`, `BeaconConfig`, `BeaconMachine`, and unit tests;
- `sys/src/libstd_r9/examples/beacon/src/main.rs`
  - CLI group/serial parsing, legacy `mesh_id`, signing RPC, fixed senders, and own-frame decode.

### Discovery

- `sys/src/libstd_r9/examples/discover/src/lib.rs`
  - beacon import, legacy cert/CRL types, local group mask, fixed verifier, validator, legacy Noise, health/roaming/projection tests;
- `sys/src/libstd_r9/examples/discover/src/main.rs`
  - CLI masks, fixed-size Factotum verification, legacy Noise dial, UDP extraction, and relay.

### Factotum

- `sys/src/libstd_r9/examples/factotum/src/proto/mesh_beacon.rs`
  - duplicated magic/lengths/domain, `BeaconState`, signer/verifier key selection, dispatch, and legacy certificate/CRL checks;
- `sys/src/libstd_r9/examples/factotum/src/proto/mod.rs`
  - already-unversioned RPC names `mesh_beacon_sign` and `mesh_beacon_verify`;
- Factotum beacon tests in `src/lib.rs`.

### Downstream descriptors and configuration

- `sys/src/libstd_r9/examples/migctl/src/discovery.rs` and `tests/drain.rs`;
- `sys/src/libstd_r9/examples/rio/src/vdesk.rs` Rustdoc;
- `nix/modules/r9/network-time.nix` and `boot-storage.nix`;
- `xtask/manifests/{arm64,amd64}/`;
- `gates/mesh/discovery-*`, `two-vm-discovery.expect`, and `nix/gates/mesh-discovery-{a64,x64}.sh`;
- `docs/r9-mesh-service-discovery.md` active design/example and minimega discovery oracle.

The installer discovery parser in `docs/r9-inst-cmd-design.md` is pseudocode; there is no current `inst/src/discovery.rs` to rename. Do not report it as migrated executable code.

## Tasks

1. Rename `MeshBeaconV1` to `MeshBeacon` everywhere, with no alias.
2. Replace magic/version/signature labels and remove duplicated constants in favor of the WP0 owners.
3. Implement the canonical full certificate reference and service-admission model.
4. Convert fixed `[u8;208]`, 144-byte TBS, UDP extraction, relay, and sender assumptions to the new bounded codec.
5. Implement canonical node signing-key provisioning and credential-bound verification from WP0.
6. Rewrite Factotum sign/verify to use canonical credentials, root pins, current CRL state, complete certificate references, and protected signing keys.
7. Replace discovery’s post-beacon legacy Noise dial with canonical segmented Noise and grants.
8. Replace `discover` and `migctl` group masks, `Option<u32>` serials, legacy `R9CR` readers, and mask eligibility with canonical types and semantics.
9. Preserve or deliberately revise health, reaping, roaming, namespace projection, revocation, and relay behavior only as specified in WP0.
10. Regenerate wire, malformed-input, every-bit tamper, replay, health, roaming, revocation, and descriptor tests.
11. Rebuild all discovery gate identities and captured/golden frames using canonical provisioning.
12. Add explicit rejection tests for `R9MSH1`, version 1, old signature labels, narrow serial/mask frames, and the interim canonical-v2-named contract if one was produced before WP0 froze the final names.

## Discovery-specific pitfalls

- A signature alone is not service authorization. Preserve the distinction between beacon authentication and post-discovery service permission.
- Do not accept a node signing key merely because it appears in the beacon.
- A file named `revoked.roar` does not select a decoder. Accept only canonical bytes.
- Do not confuse mount rebind with a fresh authentication ceremony.
- Do not claim full multi-hop shim forwarding from direct two-guest evidence.
- Update receive buffers and relay limits together; changing the encoder without the UDP/overlay paths will truncate or reject valid frames.

## WP5 focused verification

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/beacon/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/discover/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/migctl/Cargo.toml
```

Live gates where venues exist:

```sh
nix run .#boot-r9-mesh-discovery-a64
nix run .#boot-r9-mesh-discovery-x64
nix run .#boot-r9-mesh-two-vm-a64
nix run .#boot-r9-mesh-two-vm-x64
```

Run canonical discovery gates twice serially when claiming lifecycle/revocation stability.

## WP5 exit gate

- [x] `MeshBeacon` is the only type and codec; no alias exists.
- [x] Signing keys are provisioned and verified through the canonical trust chain.
- [x] Discovery admission uses canonical identity/sets or the approved policy model, never a legacy mask.
- [x] Discovery service dial uses canonical Noise.
- [x] `migctl`, gates, and descriptors use full-width certificate and group data.
- [x] Old beacons and signatures fail closed.
- [x] Evidence statements distinguish direct, relay, multi-hop, minimega, and physical coverage accurately.

---

# Work Package 6 — Remove legacy surfaces and finish configuration cutover

Depends on: WP2–WP5

## Objective

Delete obsolete production paths and make canonical behavior unconditional across configuration, schemas, manifests, and fixtures.

## Tasks

1. Delete remaining legacy certificate, CRL, Noise, enrollment, beacon, and RBAC production decoders.
2. Remove legacy and interim public API aliases and versioned module exports.
3. Remove `vaultVersion`, `noiseIkV2`, `offlineV2`, and similar compatibility selectors from Nix and `r9-nixcfg`; make canonical behavior unconditional.
4. Replace narrow UID/mask configuration in:
   - `nix/modules/r9/programs-users.nix`;
   - `nix/modules/r9/boot-storage.nix`;
   - `nix/modules/r9/security-mesh.nix`;
   - `r9-rebuild` generation/bootstrap;
   - installer wizard and schema/emitter fixtures.
5. Make policy sequences full width at configuration boundaries; use strings where JSON/JavaScript/Nix interop requires safe `u64` representation.
6. Regenerate committed desktop fixtures, including `glenda.vault`, `login.keys`, `revoked.roar`, `users`, and `users.sig`, through their canonical generator/freshness test.
7. Regenerate RBAC, isolated-identity, Nix, and live-gate fixtures; rename fixture files only when their contents and references are updated together.
8. Remove obsolete Cargo features and optional dependencies from manifests and lock/workspace metadata through normal Cargo regeneration.
9. Run the no-compatibility source audit and inspect every remaining match.

## Final no-compatibility audit

From repository root:

```sh
rg -n --glob '!target/**' --glob '!**/target/**' \
  'MeshBeaconV1|MeshBeaconV2|R9MSH[12]|R9CRED02|R9CRL002|R9IDSET1|R9GRANT2|R9LOGIN3|R9ENROL2|R9QR[12]|R9POP002|R9RBAC0[12]|R9QE0001|R9GROUP1|r9mesh[123]|start2 proto=noise_ik|mesh_id_v2|profile-v2|serve-v2|session-v2|mount-v2|export-v2|invite-v2|issue-v2|stage-v2|noiseIkV2|offlineV2' .
```

Expected remaining matches:

- historical source records;
- deliberate old-format rejection tests;
- this plan and execution evidence.

Unexpected matches in production code, current fixtures, or canonical documentation block completion.

## WP6 exit gate

- [x] No old production decoder, alias, feature selector, or fallback remains.
- [x] All current fixtures contain canonical bytes.
- [x] Configuration has one canonical behavior and full-width identity/sequence types.
- [x] Formerly gated code is built and tested by default.
- [x] Every remaining old-name match has an approved historical or negative-test reason.

---

# Work Package 7 — Canonical wiki and implementation-tour rewrite

Depends on: WP6; documentation must describe final code, not anticipated names

## Objective

Rewrite the canonical wiki and `HowItWorks.md` so readers understand the implementation without knowing planning documents or legacy/v2 profile history.

## Documentation publication scope

`tools/publish-wiki.py::canonical_files()` currently selects 76 hand-written canonical pages plus the generated Nix option reference. The audit found:

- 18 canonical pages with in-scope mesh/RBAC wire identifiers;
- 11 pages additionally containing versioned CLI/API/profile surfaces;
- 2 pages with versioned enrollment URI segments;
- 4 pages with in-scope cryptographic domain strings;
- 25 current-topic pages with planning shorthand or opaque evidence labels;
- 15 history/timeline pages with inline planning identifiers.

Counts overlap. Re-run the audit after implementation rather than relying on these counts as an editing checklist by themselves.

## A. Mesh, protocol, and implementation pages

Rewrite at least:

- `docs/mesh/identity-and-credential-formats.md`
- `docs/mesh/discovery-and-enrollment.md`
- `docs/mesh/domains-and-domctl.md`
- `docs/mesh/cpu-service.md`
- `docs/mesh/rbac-and-quotas.md`
- `docs/mesh/roads.md`
- `docs/mesh/telemetry-and-meshviz.md` only for the in-scope RBAC reference
- `docs/protocols/9p2000-aead.md`
- `docs/desktop/applications-and-terminal.md`
- `docs/storage/fossil-and-venti.md` for its policy consumer
- `docs/architecture/data-structures.md`
- `docs/architecture/live-process-migration.md`
- `docs/experiments/minimega/suites/discovery.md`
- `docs/reference/decisions.md`
- `docs/reference/glossary.md`
- relevant history pages listed below
- `HowItWorks.md`

Remove legacy/v2 comparison matrices, opt-in feature instructions, dual-profile consumer tables, and old command examples. Document one canonical model with final commands, exact bytes, limits, failure behavior, and evidence.

Keep independent namespaces explicit:

- discovery beacon;
- identity certificate/credential/CRL;
- authorization policy;
- membership/effective-group views;
- CPU clone reply;
- Roads activation notification;
- migration principal restoration;
- telemetry.

Do not describe these as versions of one general mesh protocol. Use precise size language: a fixed-size certificate may be carried inside a variable-size credential.

## B. Update contracts and conformance material before publishing byte claims

Update together:

- `ds/IDSET64.md` and its vectors;
- `docs/r9-mesh-service-discovery.md` where it remains an active source specification; otherwise mark its historical role and link to canonical docs;
- `docs/experiments/minimega/suites/discovery.md`;
- exact sizes, TBS/signature coverage, malformed-bit cases, and captured/golden frames;
- diagrams and examples containing old tags;
- `HowItWorks.md` RBAC and identity passages.

Do not invent replacement constants in documentation before code settles.

## C. Explanation-first planning cleanup

Use this pattern:

```markdown
Harvey is read-only. Only required bootstrap artifacts remain in the checkout;
it is not a mutable source tree or build input. [Retirement record](...)
```

Do not use:

```markdown
Harvey was retired in Phase 16.
```

Another example:

```markdown
Very-large-store and long-name behavior still lacks live architecture-specific
validation. [Current storage requirements](...)
```

Do not use only:

```markdown
STOR-09/11/12 remain pending.
```

Retain useful planning hyperlinks with descriptive labels. Numeric paths may remain in the destination; reader-facing labels and surrounding prose must not depend on Phase/Track/Plan/requirement IDs.

Prioritize these current-topic pages from the audit:

- `docs/architecture/live-process-migration.md`
- `docs/architecture/security.md`
- `docs/desktop/applications-and-terminal.md`
- `docs/mesh/discovery-and-enrollment.md`
- `docs/mesh/domains-and-domctl.md`
- `docs/mesh/cpu-service.md`
- `docs/mesh/telemetry-and-meshviz.md`
- `docs/development/testing-and-ci.md`
- `docs/experiments/minimega/suites/{permissions-isolation,cpusrv,control,discovery,migration-gpu,migration-proc,migration-vm,telemetry,fleet}.md`
- `docs/reference/{decisions,status-and-roadmap,source-map}.md`
- `docs/protocols/9p2000-aead.md`
- `docs/storage/fossil-and-venti.md`
- `docs/userland/rc.md`

Rewrite opaque evidence labels into the actual evidence. For example, say “isolated ARM64 certified-identity guest scenarios using synthetic credentials” rather than relying on an IS-4 label.

## D. History and timeline pages

Review and rewrite inline planning shorthand in:

- `docs/history/events/aead-resilience.md`
- `docs/history/events/appearance-ornaments.md`
- `docs/history/events/declarative-desktop-launch.md`
- `docs/history/events/distributed-mesh.md`
- `docs/history/events/early-smp-memory.md`
- `docs/history/events/identity-enrollment-migration.md`
- `docs/history/events/libstd-elf64-factotum.md`
- `docs/history/events/memory-reclaim.md`
- `docs/history/events/mesh-telemetry.md`
- `docs/history/events/minimega-experiments.md`
- `docs/history/events/modern-shell-desktop.md`
- `docs/history/events/physical-hardware.md`
- `docs/history/events/smp-scale-out.md`
- `docs/history/events/storage-engine-root.md`
- `docs/history/timeline.md`

Preserve dates, chronology, actual measurements, and limitations. Replace labels with topic-first descriptions such as “vertical-slice owner review not passed,” “store-delivered font realization,” or “full eight-way HVF soak not completed.” Link original records descriptively.

`docs/history/events/identity-enrollment-migration.md` must not imply a single identity-v3 profile: its v3 terminology belongs to the identity-bearing migration path, not a successor to every identity protocol.

## E. Documentation contract and regression check

Update `docs/development/documentation.md`:

- require one canonical pre-beta implementation;
- prohibit generation-based profile naming in current prose;
- require explanation before supporting planning links;
- prohibit planning shorthand as a substitute for technical content;
- require exact bytes and evidence to be checked against current code and newly run tests.

Add a targeted documentation terminology checker, preferably as a separate tool invoked by `.github/workflows/publish-wiki.yml` alongside link and Mermaid checks. Include tests or representative fixtures for the checker.

Avoid broad bans on `v1`, `v2`, `phase`, or `plan`. Use explicit old identifiers and planning patterns plus exclusions for Plan 9, algorithm phases, Mermaid syntax, Noise `psk2`, trust tiers, and unrelated protocol formats.

Update each page’s `Verified against` value only after verification at the new commit. Remove legacy evidence from current implementation matrices or rerun the corresponding gate; do not silently carry it forward.

## Documentation verification

```sh
python3 tools/check-docs-links.py
python3 tools/check-mermaid.py
python3 tools/publish-wiki.py \
  --destination <temporary-wiki-directory> \
  --repository <owner>/<repo> \
  --sha "$(git rev-parse HEAD)"
```

Run the new terminology checker and the searches in Appendix C. Do not manually edit or publish the GitHub Wiki mirror.

## WP7 exit gate

- [x] Canonical pages describe only final commands, formats, and behavior.
- [x] Planning links are descriptive and every point is explained in prose.
- [x] Source paths, heading anchors, diagrams, examples, and incoming links are updated together.
- [x] `HowItWorks.md` no longer reintroduces old terminology or planning-based organization.
- [x] Link, Mermaid, terminology, and local wiki-render checks pass.
- [x] Evidence claims reflect tests against canonical artifacts only.

---

# Work Package 8 — Full regression, cross-target builds, live evidence, and final review

Depends on: WP7

## Focused host suites

Run from repository root unless a manifest path says otherwise:

```sh
cargo test -p ds --test idset64
cargo test -p crypto --test identity
cargo test -p crypto --test identity_directory
cargo test -p crypto --test identity_envelopes
cargo test -p crypto --test idset64_vectors
cargo test -p crypto --test noise_ik

cargo test --manifest-path sys/src/lib/r9-issuer/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-identity-store/Cargo.toml --all-features
cargo test --manifest-path sys/src/lib/r9-identity-transport/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml

cargo test --manifest-path sys/src/libstd_r9/examples/beacon/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/discover/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/meshsession/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/enroll/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/enrollsrv/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/meshsetup/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/crlsync/Cargo.toml

cargo test --manifest-path tools/r9term/Cargo.toml --workspace
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
```

## Kernel/workspace and userland regression

```sh
cargo xtask test
cargo xtask test-9p
cargo xtask test-user
cargo xtask check
cargo xtask clippy

cargo test -p fossil --test rbac
cargo test -p port --test exportfs_rbac_reclaim
cargo test -p port --test proc_snap_wire_v2_test
cargo test -p port --test proc_mig_test
```

## Cross-target builds

```sh
for arch in aarch64 x86-64; do
  for program in beacon discover domctl enroll enrollsrv factotum meshsetup cpusrv exportfs crlsync migd migctl is4live; do
    cargo xtask std --arch "$arch" --program "$program"
  done
done
```

`is4live` is a disposable test fixture, not a program to enable in ordinary images. Rename it if the final canonical fixture naming requires it, and update this command accordingly rather than treating the old name as a compatibility requirement.

## Live gates

Run where the required venue exists and record any skipped architecture explicitly:

```sh
nix run .#boot-r9-mesh-discovery-a64
nix run .#boot-r9-mesh-discovery-x64
nix run .#boot-r9-mesh-telemetry-a64
nix run .#boot-r9-mesh-telemetry-x64
nix run .#boot-r9-mesh-two-vm-a64
nix run .#boot-r9-mesh-two-vm-x64

bash gates/mesh/is4-clients.sh

R9_IS4_DEPLOY=1 R9_IS4_TCP=1 R9_ACCEL=tcg \
  bash gates/mesh/is4-live-a64.sh

R9_IS4_DEPLOY=1 R9_IS4_TCP=1 R9_IS5_MIGRATE=1 R9_ACCEL=tcg \
  bash gates/mesh/is4-live-a64.sh
```

These are audit-baseline command names. If canonical fixture renaming changes them, update the commands and documentation in the same change; do not retain old command aliases solely for documentation compatibility.

## Mandatory negative and fresh-state tests

For every changed family, demonstrate:

1. Old legacy magic/version/signature labels fail.
2. Current interim v2/v3-named magic/version/signature labels fail.
3. Old vaults, ledgers, policies, credentials, invitations, and identity snapshots cannot silently open.
4. Canonical provisioning succeeds from empty state without legacy artifacts.
5. Fresh desktop and Android enrollment plus persisted reconnect succeed.
6. Canonical authority rotation, expiry, and revocation retain full certificate references.
7. Maximum-size and fragmented canonical objects respect all recomputed budgets.
8. No old-format failure retries through a legacy path or becomes anonymous access.

## Final documentation and source review

- Run Appendix C searches and classify every remaining match.
- Confirm no production aliases or dual readers exist.
- Confirm no legacy artifacts remain in current fixtures.
- Confirm docs evidence claims name the new commit and actual runs.
- Confirm skipped venues remain listed as pending rather than inferred passes.
- Record final results and limitations in `CANONICAL-MESH-RBAC-EXECUTION.md`.
- Stop for owner review before push or wiki publication.

---

# Appendix A — Additional implementation inventory

## A.1 Identity and transport size/offset dependencies

Baseline objects requiring recalculation after WP0:

- `R9MC`: current 256-byte certificate, 192-byte signed prefix;
- `R9CRED02`: current direct range 304–65,808 and delegated range 592–131,600;
- `R9CRL002`: current 176-byte header, 112-byte signed prefix;
- `R9GRANT2`: current 144-byte prefix plus one effective set;
- `R9ENROL2`: current 96-byte header plus two credentials and optional wrapped field;
- `R9LOGIN3`: current 128-byte header plus exact credential and effective set;
- raw transport: current 8-byte magic plus length-prefixed messages;
- Factotum segmentation: current 4096-byte RPC ceiling and at most 4000 payload bytes per part.

Do not preserve these numbers by assumption. Update constants, parsers, documentation, and tests from one recomputed contract.

## A.2 Important golden vectors and fixtures

- `ds/vectors/idset64.rs`
- `crypto/tests/idset64_vectors.rs`
- `crypto/tests/identity_envelopes.rs`
- `crypto/tests/identity_envelopes/v2.rs`
- `crypto/tests/identity_envelopes/revocation.rs`
- `crypto/tests/identity_directory.rs`
- `tools/r9term/crates/r9term-proto/tests/enrollment_v2.rs`
- `sys/src/lib/r9-identity-transport/tests/framing.rs`
- `sys/src/lib/r9-rbac/tests/membership.rs`
- `sys/src/lib/r9-rbac/tests/quota.rs`
- `sys/src/lib/r9-rbac/src/membership/writer/tests.rs`
- `xtask/fixtures/desktop/mesh/{glenda.vault,login.keys,revoked.roar,users,users.sig}`
- `gates/mesh/rbac-telemetry*.nix`
- `gates/nixcfg/fixtures/valid-mesh-rbac-quotas.nix`
- `gates/nixcfg/fixtures/valid-sec-roads-mig.nix`
- `gates/mesh/is4-*` and `sys/src/libstd_r9/examples/is4live/`

Rename test files and modules where required, but do not leave old test names implying a supported profile.

## A.3 Nix and configuration surfaces

- `nix/modules/r9/security-mesh.nix`
- `nix/modules/r9-node-options.nix`
- `nix/modules/r9/programs-users.nix`
- `nix/modules/r9/boot-storage.nix`
- `sys/src/lib/r9-nixcfg/src/schema/security_mesh.rs`
- `sys/src/lib/r9-nixcfg/src/schema/mod.rs`
- `sys/src/lib/r9-nixcfg/src/emit.rs`
- `sys/src/lib/r9-nixcfg/src/rbac_quota.rs`
- `sys/src/libstd_r9/examples/r9-rebuild/src/{generation,bootstrap}.rs`
- `sys/src/libstd_r9/examples/inst/src/wizard.rs`

Remove selectors rather than changing their default from one version to another. Preserve text-safe handling for full-width IDs above `2^53`.

---

# Appendix B — Suggested atomic commit sequence

The exact commits may be smaller, but preserve dependency boundaries:

1. `docs(planning): record canonical mesh and RBAC cutover` — this plan only.
2. `feat(identity): freeze canonical pre-beta wire contracts` — WP0 contract, no speculative implementation.
3. `feat(identity): canonicalize set credential directory and revocation formats` — WP1 and vectors.
4. `feat(enrollment): make canonical issuance storage and client enrollment default` — WP2.
5. `feat(rbac): unify full-width membership authorization and quotas` — WP3.
6. `feat(noise): make canonical grants segmented transport and protected profiles default` — WP4.
7. `feat(discovery): replace MeshBeaconV1 with canonical MeshBeacon` — WP5.
8. `refactor(mesh): remove legacy protocols and version selectors` — WP6.
9. `docs: describe canonical mesh identity discovery and RBAC` — WP7 and doc checker.
10. `test(mesh): verify canonical cutover and reject retired formats` — any final verification-only additions and execution records.

Do not add AI attribution to commit messages. Do not push without owner approval.

---

# Appendix C — Documentation and terminology searches

Run from repository root after code and documentation settle. Adjust paths if canonical publication scope changes.

## C.1 Old mesh/RBAC wire identifiers

```sh
rg -n --glob '*.md' --glob '!r9-nix-options-reference.md' \
  'MeshBeaconV1|DiscoveryBeaconV2|MeshCert|R9MC|R9CRED02|R9CRL002|R9GRANT2|R9IDSET1|R9ENROL2|R9POP002|R9POP01|R9QR[12]|R9EB1|R9PP|R9VAULT|R9LOGIN3|R9CR\b|R9RBAC0[12]|R9QE0001|R9-RBAC-01|R9CPU1|r9mesh[123]|r9enrol2|CapGrant|SignedCrlHeader|RoaringCrl' \
  docs/README.md docs/{architecture,configuration,development,desktop,experiments,history,mesh,protocols,reference,storage,userland}
```

This intentionally excludes unrelated R9MS and other protocol tags. Review `R9MC`, `R9CPU1`, and independent namespace matches against the WP0 disposition rather than applying a blind global replacement.

## C.2 URI versions

```sh
rg -n 'r9enroll://v[12]|/v[12]/(claim|enroll)' \
  docs/{mesh,desktop,architecture,history,experiments}
```

## C.3 Cryptographic labels

```sh
rg -n 'r9 (mesh|rbac|enrollment|pop)|9P2000\.aead/factotum' \
  docs/{mesh,protocols,architecture,desktop,history}
```

## C.4 Versioned API/CLI/module surfaces

```sh
rg -n 'invite-v2|stage-v2|serve-v2|session-v2|mount-v2|export-v2|profile-v2|issue-v2|issue-cert-v2|start2|factotum -2|decode_and_verify_v2|DecodedPolicyV2|noise_ik/v2|noise_ik_v2|enrollment_v2|ALL_V1' \
  docs/{mesh,protocols,desktop,history,architecture}
```

## C.5 Planning shorthand

```sh
rg -n 'Phase [0-9]+|Track [A-Z0-9]+|[Pp]lan [0-9]+-[0-9]+|GPUI\.[0-9]+|\bM[0-9]+(\.[0-9]+)?\b|\bP[0-9]+[A-Z]?\b|IS-[0-9]+|WC-[0-9]+|Owner Stop|D-29|A2-MESHVIZ' \
  docs/{architecture,desktop,development,experiments,history,mesh,protocols,reference,storage,userland}
```

Inspect matches rather than deleting legitimate protocol stages or experiment IDs mechanically. The requirement is self-contained explanation and no planning-document shorthand as a substitute.

## C.6 Reader-facing planning-link labels

```sh
rg -n '\[(Phase|Track|Plan|M[0-9]|P[0-9]|G[0-9]+|IS-|WC-|[0-9]{2}-)[^]]*\]\(' \
  docs/{architecture,desktop,development,experiments,history,mesh,protocols,reference,storage,userland}
```

## C.7 Raw planning references requiring editorial review

```sh
rg -n '\.planning/|SUMMARY\.md|PLAN\.md|CONTEXT\.md|REQUIREMENTS\.md' \
  docs/{architecture,desktop,development,experiments,history,mesh,protocols,reference,storage,userland}
```

A raw planning path is not automatically a defect. Check that the surrounding prose explains the point and the link label describes the evidence.

---

# Final completion checklist

- [ ] WP0–WP8 exit gates are satisfied with recorded evidence.
- [x] `MeshBeacon` is the only beacon type and canonical wire contract.
- [x] Mesh identity, enrollment, Noise, storage, and migration each have one production implementation.
- [x] RBAC has one full-width membership + role/scope + quota policy and decoder.
- [x] No versioned aliases, feature gates, commands, decoders, or fallback paths remain.
- [x] Legacy and interim formats have explicit rejection coverage.
- [x] Current fixtures and documentation use newly generated canonical artifacts.
- [ ] Desktop, Android, guided provisioning, discovery, CPU/import, mount/export, and RBAC workflows meet the approved parity scope.
- [x] Canonical wiki pages and `HowItWorks.md` stand on their own without planning jargon.
- [x] Host, cross-target, and available live-gate evidence is recorded with venue limitations.
- [x] Documentation links, Mermaid, terminology, and local wiki-render checks pass.
- [ ] Final owner review is complete before push or publication.
