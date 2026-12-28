# WP1 crypto consumer impact analysis

Date: 2026-12-28
Scope: WP1 task 8 shared-helper extraction and the bridge to WP4/WP5/WP6 removal of
legacy `crypto::cert` and fixed `crypto::noise_ik`.

## What changed in this step

Shared cryptographic helpers now have canonical homes independent of `MeshCert` and
the fixed Noise handshake:

- `crypto::key`: `Ed25519Signer`, `Ed25519Verifier`, `DalekEd25519`, `Dh25519`,
  `X25519`, and the checked heap-backed signing/verification path.
- `crypto::mac`: `hash_auth_domain`, `authority_binding_id`, `node_id_from_pubkey`,
  `ct_eq`, and the unchanged identity domain constants `AUTHDOM_HASH_DOMAIN`,
  `AUTHKEY_BIND_DOMAIN`, and `NODE_ID_DOMAIN`.
- `DalekEd25519` no longer uses the old 256-byte stack input buffer. `try_sign`
  returns `Option<[u8; 64]>`; `verify_strict_checked` returns `bool`. Both build
  `domain_sep || msg` in a checked heap buffer capped at
  `MAX_SIGNED_MESSAGE_LEN = 4096`, covering the max 1,168-byte beacon TBS plus its
  label. The existing `Ed25519Signer::sign` and `Ed25519Verifier::verify_strict`
  APIs and label argument semantics are unchanged. The canonical labels
  `r9 mesh cert\0` and `r9 mesh beacon sig\0` are exercised by unit tests in
  `crypto/src/key.rs`.

Transitional compilation bridges remain only so files outside this task's write
scope continue to compile today:

- `crypto::cert` re-exports `DalekEd25519`, `Ed25519Signer`, `Ed25519Verifier`,
  `AUTHDOM_HASH_DOMAIN`, `AUTHKEY_BIND_DOMAIN`, `authority_binding_id`, and
  `hash_auth_domain`.
- `crypto::noise_ik` re-exports `Dh25519`, `X25519`, and `node_id_from_pubkey`.

These are helper re-exports, not protocol aliases or fallback decoders. Remove them
once the consumers below migrate to `crypto::key` / `crypto::mac` and the legacy
`cert.rs` / fixed Noise code is deleted in WP4/WP6.

No legacy `cert.rs` or fixed-Noise protocol magic was renamed in this step. The
parallel WP1 identity work has already updated the canonical identity magic/label
values in `crypto/src/identity*`, and `crypto/src/noise_ik/v2.rs` already carries
canonical `R9GRANT\0` / `r9 mesh grant\0`; those files still import shared helpers
through the legacy paths listed below.

Legend: **Legacy-fail** means the file stops compiling or stops interoperating once
legacy cert/fixed-Noise APIs or legacy wire bytes are removed; **Helper-only** means
it only needs the helper import moved before the re-exports disappear.

---

## 1. `crypto` crate internal files

| File | Current dependency | Required follow-up |
|---|---|---|
| `crypto/src/cert.rs` | Legacy `MeshCert` (152), `SignedCrlHeader` (144), `RoaringSet`/`RoaringCrl`, `CrlChecker`, `AuthorityDirectory`, `PresentedAuthority`, `VerifiedChainOutcome`, `InlineAuthorityDir`, `CertError`, `CertFlags`, `NoRevocations`, delegated-auth record codecs, legacy `r9 mesh cert sig` / `r9 mesh crl sig` labels; helper re-exports. | WP6 delete legacy types/decoders once all consumers migrate. Do not add aliases or fallback decoders. Remove helper re-exports after the Helper-only files move to `key`/`mac`. |
| `crypto/src/crl.rs` | Legacy `SignedCrlHeader`, `MeshCert`, `RoaringCrl`/`RoaringSet`, `CertError`, `NoRevocations`, `hash_auth_domain`; legacy `decode_crl`, `recheck`, `CrlFloor::admit(&SignedCrlHeader)`, `CrlStamp::of(&SignedCrlHeader)`. | WP1/WP4 split the encoding-independent freshness/epoch policy (`Advance`, `CrlStamp`, `Freshness`, `freshness`, `current_epoch`) from legacy CRL parsing; retarget or remove legacy header APIs and switch `hash_auth_domain` to `crate::mac`. Keep scalar helpers used by `identity::revocation` and `noise_ik::v2`. |
| `crypto/src/userdir.rs` | Legacy `SignedUsersHeader` / `VerifiedUserDirectory`, `RowId`, `UserDirectory`, `ANON_UID`, `valid_name`, `interactive_name`; imports Ed25519/domain helpers from `cert`. | WP1/WP2 move name validation (`valid_name`) to a canonical shared location because `identity/directory.rs` uses it; migrate all legacy `users`/`users.sig` consumers (listed below); WP6 delete legacy directory codec and header. |
| `crypto/src/noise_ik.rs` | Legacy fixed handshake (`ClientAuthPayload`, `CapGrant`, `InitiatorHandshake`, `ResponderHandshake`, `PresentedChain`, `HandshakeOutcome`, `NoiseError`, `MSG1_LEN`/`MSG2_LEN`/`msg1_len`/`MSG1_MAX_LEN`, `AUTH_FLAG_*`); legacy cert imports; re-exports shared `Dh25519`, `X25519`, `node_id_from_pubkey`. | WP4 task 1/5 promote the improved certified exchange to `crypto::noise_ik` root while retaining shared `SymmetricState`, `Dh25519`, `X25519`, node-ID, and AEAD helpers; delete fixed legacy types/decoders after consumers move. Keep legacy protocol magics untouched in WP1. |
| `crypto/src/noise_ik/v2.rs` | `pub mod v2`; imports `super::{AUTH_FLAG_*, Blake3, Dh25519, NoiseError, SymmetricState, X25519, ct_eq, keyed_tag, node_id_from_pubkey}` and `crate::identity`; canonical `R9GRANT\0` / `r9 mesh grant\0` already present. | WP4 move these public types to the `crypto::noise_ik` root with no `v2` alias; update helper imports if re-exports disappear; all consumers must drop `noise_ik::v2`. |
| `crypto/src/noise_ik/v2/tests.rs` | Helper import `crate::cert::{DalekEd25519, Ed25519Signer}`. | Move to `crate::key`; rename with canonical test module in WP4. |
| `crypto/src/identity.rs` | `Domain::from_name` calls `crate::cert::hash_auth_domain`; legacy mention in module docs. | Switch to `crate::mac::hash_auth_domain`; remove legacy-cert reference when `cert.rs` is deleted. |
| `crypto/src/identity/credential.rs` | Helper imports from `crate::cert` and `crate::noise_ik`; canonical cert magic/label updated by parallel WP1 work. | Switch to `crate::key::*` and `crate::mac::{authority_binding_id, node_id_from_pubkey}`; add/retain canonical beacon signing-key field and validation per contract §1/WP5. |
| `crypto/src/identity/directory.rs` | Helper imports from `crate::cert`; imports `crate::userdir::valid_name`; canonical label updated. | Switch to `crate::key::*`; move/replace `valid_name` before deleting `userdir.rs`. |
| `crypto/src/identity/revocation.rs` | Helper imports from `crate::cert`; uses scalar `crate::crl` freshness types; canonical magic/label updated. | Switch to `crate::key::*`; keep scalar freshness dependency, avoid legacy `SignedCrlHeader` path. |
| `crypto/src/identity/login.rs` | Uses canonical `crate::identity` types only. | No direct legacy cert/noise import; regenerate login/snapshot fixtures when identity bytes change. |
| `crypto/src/identity.rs` tests: `crypto/tests/identity.rs`, `identity_directory.rs`, `identity_envelopes.rs`, `identity_envelopes/revocation.rs`, `identity_envelopes/v2.rs` | Helper-only imports from `crypto::cert` / `crypto::noise_ik`. | Move helper imports to `crypto::key` / `crypto::mac`; fixtures already being regenerated by WP1. |
| `crypto/tests/cert.rs`, `cert_chain.rs`, `crl.rs` | Legacy cert/CRL types and Noise helper imports. | Keep until legacy APIs are deleted; then remove or replace with canonical identity tests; no production fallback. Current focused suites pass. |
| `crypto/tests/noise_ik.rs` | Legacy fixed Noise types + legacy `MeshCert`/`hash_auth_domain`. | WP4 replace with canonical root Noise/grant tests; delete legacy fixed-message tests with the protocol. |
| `crypto/examples/is5_crl.rs` | Helper import `crypto::cert::{DalekEd25519, Ed25519Signer}` + identity. | Switch helper import to `crypto::key`; regenerate output if canonical CRL/identity bytes changed. |

---

## 2. Legacy cert / CRL / fixed-Noise production consumers

### Kernel (`port`)

| File | Legacy symbols/use | Required follow-up |
|---|---|---|
| `port/src/mesh.rs` | `DalekEd25519`, `CapGrant`, `hash_auth_domain`; legacy `mesh_id` / `CapGrant` channel state and helper tests. | WP4 migrate to canonical protected profiles, canonical Noise/grant types, canonical identity; helper imports to `key`/`mac`. |
| `port/src/exportfs.rs` | Legacy `CertError`, `CrlChecker`, `MeshCert`, `NoRevocations`, `RoaringCrl`; `set_cap_grant(&CapGrant)`. | WP4 canonical credential/revocation/grant and certified export parity; remove legacy cert/CRL/grant decoders. |
| `port/src/exportfs/certified.rs` | `crypto::noise_ik::v2::Grant`. | WP4 move to `crypto::noise_ik::Grant` and canonical grant lifecycle; complete certified export parity scope. |
| `port/src/mesh/certified.rs` | `crypto::crl::{CrlStamp, freshness}` scalar + `crypto::identity`; no legacy cert/noise import. | Keep scalar freshness or move with canonical revocation; regenerate identity fixtures. |
| `port/src/reclaim_batch.rs` | `CrlChecker`, `RoaringCrl`, `RoaringSet`. | WP4 rewrite to canonical `VerifiedCrl` / `Revocations` / `CertificateRef` rechecks. |
| `port/src/devmnt.rs` | `Option<crypto::noise_ik::CapGrant>` capability path. | WP4 migrate to canonical grant/segmented transport; remove fixed `CapGrant`. |
| `port/src/principal.rs` | `crypto::identity::login` types; doc references `R9LOGIN3`. | WP4 task 9 canonical identity-bearing migration and `R9LOGIN\0` snapshot/login fixtures. |
| `port/src/migration_wire.rs` | `crypto::identity::login` constants. | WP4 task 9 canonical `R9PSNAP\0` envelope; regenerate migration tests. |
| `port/src/proc_mig.rs` | `identity::login::ParsedLogin::decode` restore path. | WP4 task 9 canonical login/snapshot bytes; reject old anonymous/identity blocks. |
| `port/src/forward.rs` | Comment mentions `CapGrant` only. | Update comment when legacy grant is removed (no API break). |

Kernel tests/fixtures using legacy APIs: `port/tests/aead_exportfs.rs`,
`port/tests/exportfs_rbac_reclaim.rs` (also hardcodes `R9GRANT2`),
`port/tests/proc_mig_test.rs`, and `port/tests/proc_snap_wire_v2_test.rs`
(canonical identity/login/migration fixtures). Regenerate or replace with canonical
credential/CRL/grant/migration vectors in WP4; do not convert old bytes.

### `sys/src/lib/*` crates

| File | Legacy symbols/use | Required follow-up |
|---|---|---|
| `sys/src/lib/r9-identity-transport/src/segments.rs` | Hardcoded `R9GRANT2` and `R9CRED02` decoder prefixes. | WP4 tasks 3/4/5 update to `R9GRANT\0` / `R9CRED\0\0` (and canonical bounds); `tests/framing.rs` fixtures regenerate. |
| `sys/src/lib/r9-identity-store/src/bin/witness.rs` | Helper `DalekEd25519`/`Ed25519Signer` from `crypto::cert`; `crypto::noise_ik::v2::Secret`. | Switch helper import to `crypto::key`; WP4 root `crypto::noise_ik::Secret`; WP2 regenerate store/publication fixtures and canonical magics. |
| `sys/src/lib/r9-identity-store/src/tests.rs` | Helper imports from `crypto::cert`; identity fixtures. | Switch helper imports; regenerate canonical identity/publication fixtures (WP1/WP2). |
| `sys/src/lib/r9-identity-store/src/witness.rs` | Helper `DalekEd25519`/`Ed25519Verifier`/`Ed25519Signer` imports. | Switch to `crypto::key`; update witness fixture bytes for canonical identity/CRL. |
| `sys/src/lib/r9-identity-store/src/storage.rs`, `current.rs`, `lib.rs` | Uses `crypto::identity::*` and scalar `crypto::crl`; no direct legacy cert/noise API. | WP2 regenerate canonical identity/CRL/store fixtures and check old persistence rejection. |
| `sys/src/lib/r9-identity-store/tests/custodian.rs` | Helper `DalekEd25519`/`Ed25519Signer` and identity fixtures. | Switch helper imports; regenerate fixtures. |
| `sys/src/lib/r9-pkgstore/src/lib.rs` | Helper-only `DalekEd25519`, `Ed25519Signer`, `Ed25519Verifier` from `crypto::cert`. | Switch helper imports to `crypto::key` (no legacy protocol dependency). |
| `sys/src/lib/r9-rbac/src/lib.rs` | Helper-only `Ed25519Verifier`/`Ed25519Signer`/`DalekEd25519`/`hash_auth_domain` from `crypto::cert`; old RBAC codec/labels. | WP3 replace both RBAC codecs with canonical `R9RBAC\0\0` API; switch helper imports to `key`/`mac`. |
| `sys/src/lib/r9-rbac/src/membership/wire.rs` | Helper `DalekEd25519`/`Ed25519Verifier`; `crypto::identity::directory`; `crypto::userdir::valid_name`. | WP3 canonical membership/wire; switch helper imports; replace `valid_name` dependency when legacy userdir retires. |
| `sys/src/lib/r9-rbac/src/membership/writer.rs` | Helper `DalekEd25519`/`Ed25519Signer`; identity directory/types. | WP3 canonical directory signing; switch helper imports. |
| `sys/src/lib/r9-rbac/src/membership/writer/tests.rs`, `sys/src/lib/r9-rbac/tests/membership.rs`, `tests/quota.rs` | Helper imports from `crypto::cert` + identity fixtures. | Switch helper imports; regenerate RBAC/identity fixtures in WP3. |
| `sys/src/lib/r9-roads/src/lib.rs` | Legacy `MeshCert`, `SignedCrlHeader`, `RoaringSet`, `CertFlags`, `CERT_SIGN_DOMAIN`, `MESH_CERT_VERSION`, `Ed25519Verifier`; helpers `hash_auth_domain`, `Dh25519`, `X25519`, `node_id_from_pubkey`; embedded tests. | Per contract §7/WP4, port Roads to canonical credentials/CRL/RBAC where feasible or obtain explicit owner acknowledgment for retirement; never accept legacy `MeshCert`/`SignedCrlHeader`. Switch helpers to `key`/`mac`. |
| `sys/src/lib/r9-issuer/src/lib.rs` + `tests/lifecycle.rs` | Uses `crypto::identity` types only. | WP2 regenerate canonical identity/issuer fixtures. |
| `sys/src/lib/r9-nixcfg/src/{emit.rs,schema/mod.rs,schema/security_mesh.rs}` and installer tests | `noise_ik_v2_enable` / `noiseIkV2` / vault profile selectors. | WP6 remove compatibility selectors and make canonical behavior unconditional (config, not compile-time crypto API). |

### `sys/src/libstd_r9/examples/*`

| File | Legacy symbols/use | Required follow-up |
|---|---|---|
| `beacon/src/lib.rs` | Legacy `MeshCert`, `CertFlags`, `RoaringCrl`, `hash_auth_domain`, `Ed25519Verifier`; local `BEACON_SIGN_DOMAIN = b"r9 mesh beacon sig"`; legacy fixed verification. | WP5 rewrite this crate to `crypto::beacon` canonical `MeshBeacon` (magic `R9BEACON`, no version, variable set/frame), canonical credential-bound Ed25519 key at cert bytes `144..176`, label `r9 mesh beacon sig\0`; helper imports to `key`/`mac`; delete old `MeshCert` verification. Beacon sign/verify uses checked `DalekEd25519` path up to 1,168-byte TBS. |
| `beacon/src/main.rs` | Calls beacon lib and legacy Factotum `mesh_id`/sign RPC; no direct crypto import. | WP5 canonical CLI/options/credential reference/sign RPC; remove masks/old serial assumptions. |
| `discover/src/lib.rs` | Legacy `MeshCert`, `RoaringCrl`, `RoaringSet`, `CertFlags`, `DalekEd25519`, fixed `ClientAuthPayload`/`InitiatorHandshake`/`ResponderHandshake`/`CapGrant`/MSG1/MSG2/AUTH_FLAG, `node_id_from_pubkey`; `R9CR` header parse at line ~670; embedded legacy tests. | WP5 rewrite discovery to canonical `MeshBeacon`/credential/CRL and canonical segmented Noise; remove `R9CR`/Roaring and mask code; switch helper imports; regenerate tests/fixtures. |
| `discover/src/main.rs` | Uses discover lib, legacy Factotum verification/Noise/relay assumptions. | WP5 canonical beacon/RPC/relay path and buffer limits (52+1232+1 UDP, 40+1232 overlay). |
| `cpusrv/src/admission.rs` | `use crypto::noise_ik::v2 as noise`; identity types. | WP4 move to root `crypto::noise_ik`; canonical profile/identity fixtures. |
| `cpusrv/src/admission/listener.rs` | Helper `crypto::noise_ik::node_id_from_pubkey`; identity types. | Switch helper import to `crypto::mac`; keep canonical identity rechecks. |
| `cpusrv/src/admission/live.rs`, `src/certified.rs` | Identity canonical types only (no legacy cert/noise API). | Regenerate canonical credential/policy fixtures in WP2/WP4. |
| `cpusrv/src/e2e.rs` | Legacy cert/CRL imports + helper Noise imports + userdir `SignedUsersHeader` fixtures. | WP4 regenerate e2e fixtures with canonical identity/CRL and canonical Noise; switch helpers. |
| `cpusrv/src/e2e/admission.rs` | Helper Ed25519 import; identity fixtures; hardcoded `R9GRANT2` in test fixture at line ~493. | Switch helper imports; update canonical grant magic and identity fixtures. |
| `cpusrv/src/e2e/admission/public.rs` | Helper `Dh25519`/`X25519` imports; identity login. | Switch helper imports; regenerate identity fixtures. |
| `cpusrv/src/gen1_bridge.rs` | Legacy `CrlChecker`, `InlineAuthorityDir`, `RoaringCrl`, `SignedCrlHeader`, `MeshCert`, `RoaringSet`, `MESH_CERT_VERSION`, `NoRevocations`, `hash_auth_domain`, `SIGNED_CRL_HDR_LEN`. | WP4/WP6 migrate or remove legacy bridge; no legacy cert/CRL decoders remain. |
| `cpusrv/src/import.rs` | `NoRevocations`. | WP4 canonical revocation verification. |
| `cpusrv/src/main.rs` | `InlineAuthorityDir`. | WP4 canonical credential/pin verification. |
| `cpusrv/src/pump.rs` | `CrlChecker`, `NoRevocations`. | WP4 canonical revocation rechecks. |
| `cpusrv/src/sealed_session.rs` | `CrlChecker`. | WP4 canonical revocation rechecks. |
| `cpusrv/tests/role_inversion.rs` | Legacy cert/CRL + fixed Noise types (`ClientAuthPayload`, `CapGrant`, `InitiatorHandshake`, `ResponderHandshake`, `MSG1_LEN`, `AUTH_FLAG_HAS_CERT`, etc.). | WP4 rewrite to canonical root Noise/grant and canonical identity/CRL fixtures. |
| `crlsync/src/lib.rs` | `InlineAuthorityDir`; scalar `crypto::crl::{Advance, CrlFloor, decode_crl}`. | WP2/WP4 retarget CRL sync to canonical `VerifiedCrl`/`CrlState`; drop legacy `decode_crl`/header path. |
| `crlsync/src/tests.rs` | Legacy `RoaringSet`, `SignedCrlHeader`, helper Ed25519/hash. | Regenerate canonical CRL fixtures. |
| `domctl/src/invite.rs` | Legacy `CertFlags`, `MESH_CERT_LEN`, `MeshCert`; embedded legacy tests. | WP2 retire legacy invite; canonical enrollment/invitation must not accept `MeshCert`; switch helpers. |
| `domctl/src/issue_v2.rs` | Helper Ed25519 imports; identity types; hardcoded old label `b"r9 mesh cert v2\0"` at line ~368. | WP2 replace with canonical `r9 mesh cert\0` via shared identity owner; implement canonical beacon key/PoP fields; switch helper imports. |
| `domctl/src/lib.rs` | Legacy cert/CRL/userdir imports and implementations. | WP2/WP3 canonical issuance/RBAC/user directory; remove legacy `MeshCert`, `RoaringSet`, `SignedUsersHeader` paths. |
| `domctl/src/main.rs` | `MeshCert`, `encode_delegated_auth_record`, userdir `RowId`. | WP2 canonical delegated credential encoding; remove legacy auth record. |
| `domctl/src/rbac_cmd.rs`, `rbac_compile.rs` | Helper Ed25519/hash imports from `crypto::cert`. | WP3 switch to `key`/`mac` and canonical RBAC API. |
| `domctl/src/rbac_wire.rs` | `pub use crypto::cert::{Ed25519Signer, Ed25519Verifier}`; test `DalekEd25519`. | WP3 re-export from `crypto::key` or use canonical helper path; canonical RBAC wire. |
| `domctl/tests/qr_draw_e2e.rs`, `tests/rbac_domctl_gates.rs`, `tests/rbac_membership.rs` | Legacy cert/Noise helper imports + identity fixtures. | Regenerate canonical fixtures and helper imports in WP2/WP3. |
| `enroll/src/lib.rs` | Legacy `CertFlags`, `InlineAuthorityDir`, `MeshCert`, `NoRevocations`, `RoaringCrl`, `RoaringSet`, `SignedCrlHeader`, `hash_auth_domain`. | WP2 canonical enrollment flow; remove legacy `MeshCert`/Roaring CRL/userdir parsing. |
| `enroll/src/tests.rs` | Legacy test helpers `Ed25519Signer`, `MESH_CERT_VERSION`, `RoaringSet`, `authority_binding_id`, `hash_auth_domain`, Noise helpers. | Regenerate canonical enrollment fixtures. |
| `enroll/tests/offline_v2.rs` | Helper imports + identity + `crypto::noise_ik::{v2 as noise}`. | WP2 rename/wire canonical offline enrollment; WP4 root Noise module. |
| `enroll/v2/src/lib.rs` | `crypto::identity` canonical types old module/package `enroll/v2`. | WP2 make canonical package/module and re-export-free; regenerate fixtures. |
| `enrollsrv/src/cert_signer.rs` | Legacy `MeshCert`, `CertFlags`, `NoRevocations`, `InlineAuthorityDir`, `MESH_CERT_VERSION`, helpers `authority_binding_id`, `hash_auth_domain`, `node_id_from_pubkey`. | WP2 canonical issuer/certificate signer: 256-byte canonical cert, label `r9 mesh cert\0`, beacon key binding/PoP, canonical group set; switch helpers to `key`/`mac`. |
| `enrollsrv/src/crl.rs` | Legacy `SignedCrlHeader`, `RoaringSet`, `SIGNED_CRL_HDR_LEN`, helper imports. | WP2/WP1 migrate to canonical `CrlFields`/`VerifiedCrl` and canonical `r9 mesh crl\0`; delete Roaring format. |
| `enrollsrv/src/main.rs` | Legacy `MeshCert`, `MESH_CERT_LEN`, helper Ed25519; identity `MAX_CREDENTIAL_LEN`/`ParsedCredential`. | WP2 canonical serving/credential fixtures. |
| `enrollsrv/src/namespace.rs` | Legacy test fixture certs/helpers (`MeshCert`, `MESH_CERT_VERSION`, `hash_auth_domain`, Noise helpers). | Regenerate canonical fixtures. |
| `enrollsrv/src/pop_tracker.rs` | `MeshCert`; embedded legacy cert/helper tests. | WP2 canonical enrollment PoP (`r9 mesh beacon key pop\0` + `R9POP\0\0\0` confirmation separation). |
| `enrollsrv/src/service.rs` | `MeshCert`; embedded legacy `SignedCrlHeader::decode_and_verify`/`RoaringSet` tests and helper imports. | WP2 canonical credential/CRL verification; regenerate tests. |
| `enrollsrv/src/wire_bundle.rs` | Embedded legacy cert fixtures/helpers. | WP2 canonical enrollment bundle (`R9ENROL\0`) fixtures. |
| `enrollsrv/src/issue_v2.rs` + `issue_v2/durable.rs` + `durable/delivery.rs` | Identity/crl scalar and old magic/state bytes. | WP2 canonical issuance/ledger/claim/expiry magics and fixtures. |
| `enrollsrv/tests/issue_v2.rs` | Helper Ed25519 import + identity fixtures. | Switch helper import; regenerate canonical fixtures. |
| `factotum/src/crlview.rs` | Legacy `InlineAuthorityDir`, `RoaringCrl`, `RoaringSet`, `SignedCrlHeader`, `crypto::crl::decode_crl`. | WP4 canonical `VerifiedCrl`/`CrlState`; retain scalar `freshness`/`current_epoch`; reject missing/stale CRL fail-closed. |
| `factotum/src/login.rs` | `MeshCert` import, `userdir::valid_name`. | WP2/WP4 canonical credential/login; retire legacy `MeshCert` parsing and legacy users directory. |
| `factotum/src/login/tests.rs` | Legacy cert/CRL/Noise/userdir fixtures and helper imports (`CertError`, `authority_binding_id`). | Regenerate canonical fixtures; switch helper imports. |
| `factotum/src/meshkey.rs` | Legacy `CertFlags`, `MESH_CERT_LEN`, `MeshCert`, `hash_auth_domain`, `Dh25519`, `X25519`; legacy `mesh_id` handling. | WP2/WP4/WP5 canonical protected `mesh_id` profile with separate `!sign` beacon seed and canonical `!priv`/X25519; no legacy cert fields; helper imports. |
| `factotum/src/meshkey_tests.rs` | Legacy helper `authority_binding_id`, `MESH_CERT_VERSION`, `DalekEd25519`, `node_id_from_pubkey`. | Regenerate canonical key fixtures and helper imports. |
| `factotum/src/migration.rs` | `crypto::noise_ik::v2::{Salt, Secret}`, identity login. | WP4 root Noise API and canonical identity-bearing migration only (`R9LOGIN\0`/`R9PSNAP\0`); reject anonymous/old. |
| `factotum/src/proto/mesh_beacon.rs` | Legacy `CertFlags`, `CrlChecker`, `DalekEd25519`, `MeshCert`, `RoaringCrl`, `Ed25519Verifier`, `hash_auth_domain`; duplicated `BEACON_SIGN_DOMAIN = b"r9 mesh beacon sig"`. | WP5 rewrite to `crypto::beacon` owner constants; sign/verify canonical TBS (≤1,168 bytes) with label `r9 mesh beacon sig\0`; credential-bound leaf key `144..176`; live canonical chain/pin/fresh-CRL checks; no `!priv` fallback. Uses checked Ed25519 path (`try_sign`). |
| `factotum/src/proto/noise_ik.rs` | Legacy fixed Noise types (`AUTH_FLAG`, `CapGrant`, `ClientAuthPayload`, `InitiatorHandshake`, `ResponderHandshake`, `MSG*`, `msg1_len`) + legacy cert/CRL/userdir imports. | WP4 task 5/6 delete legacy decoder after canonical segmented Noise is default; switch remaining helpers and tests. |
| `factotum/src/proto/noise_ik_v2.rs` | `crypto::noise_ik::v2::{self, Client, Decision, Error, Outcome, Request, Secret, Server}`. | WP4 rename module to canonical `proto::noise_ik` and import from `crypto::noise_ik` root; no `v2` alias. |
| `factotum/src/proto/noise_ik_v2/resident.rs` | Helper `crypto::noise_ik::{Dh25519, X25519}`; identity types. | WP4 root API and helper path; canonical protected profiles / grant; regenerate fixtures. |
| `factotum/src/proto/noise_ik_v2/tests.rs` | Helper Ed25519/Dh/X imports + identity fixtures. | Update helper imports; regenerate canonical tests. |
| `factotum/src/proto/mod.rs`, `src/fs.rs`, `src/rpc.rs`, `src/main.rs` | `noise_ik_v2` module/RPC names, `start2`/`local_noise_v2`, resident profile path. | WP4 tasks 3/4/7 rename to canonical `start`/`serve`/`session`/profile; remove `start2` and legacy module names. |
| `factotum/src/supervise.rs` | Legacy `CertError`, `InlineAuthorityDir`, `MeshCert`, `RoaringCrl` + CRL monitor. | WP4 canonical `VerifiedCrl`/`CrlState` rechecks and fail-closed handling. |
| `factotum/src/vault.rs` | Legacy `CertFlags`, `MeshCert`, `Dh25519`, `X25519`, `userdir::interactive_name`. | WP2 canonical protected vault/profile; remove legacy cert fields and `mesh_id_v2`; keep local seed custody. |
| `factotum/src/vault/v2.rs` | `crypto::noise_ik::{Dh25519, X25519, v2 as noise}`, identity types, hardcoded `R9CRED02` at line ~164. | WP2 canonical `mesh_id` payload + canonical credential bytes; WP4 root Noise module; remove old magic/version selectors. |
| `factotum/src/vault/v2/tests.rs` | Helper Ed25519 import + identity fixtures + old `R9CRED02` in test header. | Regenerate canonical vault/identity fixtures. |
| `factotum/src/lib.rs` | Embedded tests import legacy cert/Noise/userdir fixtures. | Regenerate or delete legacy tests in WP4/WP6. |
| `factotum/src/noise_ik_tests/chain.rs` | Legacy fixed Noise chain tests (`PresentedAuthority`, `ClientAuthPayload`, `InitiatorHandshake`, `msg1_len`). | Delete with legacy fixed Noise in WP4; canonical root tests cover attested exchange. |
| `fossilsrv/src/policy.rs` | Helper `DalekEd25519` from `crypto::cert`. | WP3 switch helper import to `crypto::key` and canonical RBAC policy. |
| `fossilsrv/tests/handler.rs` | Helper imports + identity/RBAC fixtures. | Regenerate canonical fixtures in WP3. |
| `inst/src/lib.rs` | `crypto::cert::MeshCert::from_bytes` server cert path. | WP2 migrate installer enrollment/verification to canonical `ParsedCredential`/`VerifiedCredential`. |
| `inst/src/wizard.rs` | `noise_ik_v2_enable` config field. | WP6 remove config selector and emit canonical behavior. |
| `is4live/src/main.rs` | `crypto::identity::*`; `crypto::noise_ik::{Dh25519, X25519, v2}`. | WP4 root Noise API and canonical fixtures; WP5 live gate identity provisioning. |
| `is4live/src/provision.rs` | Helper `DalekEd25519`/`Ed25519Signer`. | Switch helper import; regenerate fixtures. |
| `meshsession/src/crl.rs` | Legacy `CrlChecker`, `InlineAuthorityDir`, `RoaringCrl`, `SignedCrlHeader`. | WP4 canonical CRL/credential rechecks. |
| `meshsession/src/crl_tests.rs` | Legacy CRL/cert test fixtures/helpers. | Regenerate canonical fixtures. |
| `meshsession/src/factotum.rs` | Legacy fixed `MSG1_LEN`, `MSG1_MAX_LEN`, `MSG2_LEN`. | WP4 canonical segmented transport lengths/RPC. |
| `meshsession/src/lib.rs` | Inline `crypto::noise_ik::CapGrant`, `crypto::cert::CertFlags::USER`, userdir mentions. | WP4 canonical grant/credential types; remove `CapGrant`/legacy cert flag check. |
| `meshsession/src/ninep.rs` | `CapGrant`, legacy fixed `MSG1_LEN`/`MSG2_LEN`/`ResponderHandshake`; embedded legacy tests. | WP4 rewrite canonical 9P auth framing and tests; remove fixed Noise. |
| `meshsession/src/raw.rs` | Legacy `MSG1_LEN`/`MSG1_MAX_LEN`/`MSG2_LEN`. | WP4 canonical raw transport framing (`r9mesh\0\0`, canonical lengths/bounds). |
| `meshsession/src/segmented.rs` + `tests.rs` | Identity types; tests hardcode `R9GRANT2`/`R9CRED02`; embedded legacy helpers. | WP4 canonical grant/credential magic/bounds and fixtures. |
| `meshsetup/src/main.rs` | `read_cert` returns `crypto::cert::MeshCert`; userdir. | WP2 guided provisioning canonical identity/credential; remove legacy cert reader. |
| `meshsetup/src/provision.rs` | Legacy `CertFlags`, `MeshCert`, `InlineAuthorityDir`, `RoaringSet`, `SignedCrlHeader`, `hash_auth_domain`, Noise helpers, `userdir::{RowId, SignedUsersHeader, UserDirectory, UserRow, verify_signed}`. | WP2 port guided provisioning to canonical enrollment/credential/CRL/directory; regenerate fixtures; no legacy `MeshCert`/`users.sig` v2. |
| `meshsetup/src/runtime.rs` | `CertFlags`, `RoaringCrl`, raw `MESH_CERT_LEN` checks. | WP2 canonical credential/CRL validation. |
| `meshsetup/src/state.rs` | Legacy `MeshCert`, `InlineAuthorityDir`, `SignedCrlHeader`, `CertFlags`, helpers, `userdir::{UserDirectory, verify_signed, valid_name}`. | WP2 canonical persisted state; reject old persisted state; switch helper imports. |
| `meshsetup/tests/cli.rs`, `tests/provisioning.rs` | Legacy Noise helper imports, cert/CRL fixtures, `crypto::userdir::verify_signed`. | Regenerate canonical guided-setup fixtures/tests in WP2. |
| `migctl/src/discovery.rs` | `crypto::cert::RoaringSet`; legacy `R9CR`/Roaring serial parser at ~line 236. | WP5 remove legacy descriptor/mask/serial/R9CR decoding; canonical full refs + canonical CRL. |
| `migctl/tests/drain.rs` | `RoaringSet` fixture. | Regenerate canonical discovery/migctl fixtures in WP5. |
| `nettools/src/remote/exec/tests.rs` | Legacy cert/CRL/Noise helper imports + `crypto::userdir::SignedUsersHeader`. | WP4 port `rx`/remote exec or retire with owner acknowledgment; regenerate tests. |
| `nettools/src/remote/ssh2.rs` | Helper-only `DalekEd25519`, `Ed25519Signer`, `Ed25519Verifier`, `Dh25519`, `X25519`. | Switch helper imports to `key`/`mac`; check canonical profile use. |
| `r9-rebuild/src/bootstrap.rs` | Legacy `MeshCert`, `InlineAuthorityDir`, `RoaringCrl`, `RoaringSet`, `SignedCrlHeader`, `CertFlags`, `MESH_CERT_VERSION`, helpers, userdir. | WP2/WP6 regenerate bootstrap provisioning on canonical artifacts; remove legacy cert/CRL parsers. |
| `r9-rebuild/tests/lb2.rs` | Legacy cert/CRL helpers/fixtures. | Regenerate canonical tests in WP2. |
| `roadssrv/src/crl_publisher.rs` | Legacy `CertError`, `RoaringSet`, `SignedCrlHeader`, `SIGNED_CRL_*`, `CRL_SIGN_DOMAIN`, Ed25519 helpers. | Contract §7/WP4: port Roads CRL publishing to canonical `r9 mesh crl\0`/`VerifiedCrl` or obtain explicit owner retirement; no `SignedCrlHeader`/Roaring acceptance. |
| `roadssrv/src/frost.rs` | Helper `DalekEd25519`, `Ed25519Verifier`. | Switch helper import; port/reject legacy Roads federation as required. |
| `roadssrv/src/pop_registry.rs` | `MESH_CERT_LEN`; canonical registry? | Port to canonical enrollment PoP/credential lengths; remove 152-byte assumptions. |
| `roadssrv/src/signing.rs` | Legacy `MeshCert`, `CERT_SIGN_DOMAIN`, `CRL_SIGN_DOMAIN`, `CertFlags`, `hash_auth_domain`, helpers; `Noise_ik::Dh25519` tests. | Port to canonical cert/credential signing labels (`r9 mesh cert\0` etc.) and Ed25519 key/verification; or owner-approved retirement. |
| `roadssrv/src/types.rs` | Legacy `MeshCert`, `MESH_CERT_LEN`, `MESH_CERT_VERSION`, `CERT_SIGN_DOMAIN`, 88-byte TBS assumptions; `node_id_from_pubkey` inline. | Port canonical 256-byte cert / full refs / credential binding; switch helper import; remove old offsets. |
| `roadssrv/src/vfs.rs` | `MESH_CERT_LEN`, `MeshCert`. | Port canonical credentials / file formats. |
| `roadssrv/tests/frost.rs`, `tests/roadssrv_gates.rs`, `tests/vfs.rs` | Legacy cert/CRL/helper fixtures. | Regenerate or retire with Roads port/retirement decision. |
| `tools/perm-suites/src/fixture.rs` | Legacy `CertFlags`, `DalekEd25519`, `MeshCert`, `RoaringSet`, `hash_auth_domain`. | WP3/WP4 regenerate permission fixtures with canonical identity/RBAC/CRL; remove legacy cert fixture. |
| `tools/r9term/crates/r9term-android-ffi/src/enroll.rs` | Legacy cert/noise/userdir imports + legacy cert helpers in tests. | WP2 canonical Android enrollment/profile; WP4 canonical session; remove legacy cert parsing; switch helpers. |
| `tools/r9term/crates/r9term-android-ffi/src/session.rs` | `MeshCert::from_bytes`, `InlineAuthorityDir`, `NoRevocations`, fixed Noise session. | WP4 canonical certified session/profile; no legacy cert/Noise. |
| `tools/r9term/crates/r9term-desktop/src/enroll.rs` | Legacy `CertFlags`, `MeshCert`, `NoRevocations`, userdir `ANON_UID`. | WP2 canonical enrollment/profile; remove legacy pinned/empty-certificate path. |
| `tools/r9term/crates/r9term-desktop/src/profile.rs` | Legacy `MeshCert`, `Dh25519`/`X25519`. | WP2 canonical protected profile + companion credential; WP4 root Noise helper imports. |
| `tools/r9term/crates/r9term-desktop/src/session.rs` | Legacy cert/CRL/fixed Noise types. | WP4 canonical session; helper imports to `key`. |
| `tools/r9term/crates/r9term-desktop/tests/enrolled.rs`, `tests/enrolled_cpusrv.rs` | Legacy cert/CRL/fixed Noise fixture imports + userdir SignedUsersHeader. | Regenerate canonical desktop fixtures/tests in WP2/WP4. |
| `tools/r9term/crates/r9term-proto/src/enrollment_v2.rs` | `crypto::identity` canonical types; `crypto::crl::current_epoch`; docs mention `R9CRED02`; old enrollment magic/label (`R9ENROL2` etc. though current parallel work may update). | WP2 canonical bundle/QR/URI and namespace rename to `enrollment`; regenerate fixtures; scalar CRL policy can stay. |
| `tools/r9term/crates/r9term-proto/src/enrollment_v2/qr.rs` | Helper `crypto::noise_ik::node_id_from_pubkey`. | Switch helper import to `crypto::mac`; WP2 canonical QR; regenerate. |
| `tools/r9term/crates/r9term-proto/src/handshake.rs` | Legacy `CertError`, `CertFlags`, `CrlChecker`, `InlineAuthorityDir`, `MeshCert`, `VerifiedChainOutcome`, fixed Noise/cert/CRL imports + embedded tests. | WP4 canonical handshake/grant/segmented transport; delete legacy fixed Message 1/2; regenerate tests. |
| `tools/r9term/crates/r9term-proto/src/qr_enroll.rs` | Legacy cert/CRL/fixed Noise helper imports + node_id. | WP2 remove legacy QR/enrollment parser after canonical desktop/Android cutover; switch helper imports; regenerate tests. |
| `tools/r9term/crates/r9term-proto/tests/enrollment_v2.rs` | Helper Ed25519 import + identity fixtures. | Switch helper import; regenerate canonical fixtures. |

---

## 3. Production files that do not name legacy cert/noise but consume the affected wire bytes

These are not compile failures from the Rust helper extraction, but they hardcode
legacy magics/labels or accept legacy identity/CRL/grant bytes and must move in the
same dependency-ordered wave:

| File | Affected bytes/API | Follow-up |
|---|---|---|
| `sys/src/lib/r9-identity-transport/src/segments.rs` (+ `tests/framing.rs`) | `R9GRANT2`, `R9CRED02` | WP4 canonical `R9GRANT\0`/`R9CRED\0\0`; regenerate framing fixtures. |
| `sys/src/lib/r9-identity-store/src/*` | identity credential/CRL/directory/login bytes and publication stream magics (`R9PAIR01`, `R9LIST01`, `R9WIT001`, `R9ACK002`, etc.) | WP2 canonical storage/publication fixtures; regenerate from canonical generators. |
| `sys/src/lib/r9-rbac/src/lib.rs`, `membership/*` | `R9RBAC01`/`R9RBAC02`, `R9GROUP1`, old labels/masks; `userdir::valid_name` | WP3 replace with unified canonical `R9RBAC\0\0` and canonical membership/directory fixtures. |
| `port/src/principal.rs`, `migration_wire.rs`, `proc_mig.rs`, `port/tests/proc_*` | `R9LOGIN3`/`R9PSNAP1` login/snapshot bytes | WP4 task 9 canonical `R9LOGIN\0` / `R9PSNAP\0`; reject anonymous/old snapshots. |
| `sys/src/libstd_r9/examples/factotum/src/vault/v2.rs` (+ tests) | `R9CRED02` header checks, old vault/profile payloads | WP2 canonical `mesh_id`/companion credential bytes, canonical vault labels/bytes; remove old reader. |
| `sys/src/libstd_r9/examples/factotum/src/proto/mesh_beacon.rs`, `beacon/src/lib.rs` | legacy `MeshCert`/`RoaringCrl`/`R9CR`/old beacon label assumptions | WP5 canonical beacon/credential/CRL and label `r9 mesh beacon sig\0`. |
| `sys/src/libstd_r9/examples/discover/src/lib.rs`, `migctl/src/discovery.rs` | `R9CR`/Roaring CRL, legacy cert/beacon masks, `R9MSH1`/208-byte assumptions | WP5 canonical `MeshBeacon`/`VerifiedCrl`/full refs/sets. |
| `sys/src/libstd_r9/examples/domctl/src/issue_v2.rs` | hardcoded `r9 mesh cert v2\0` | WP2 use canonical `r9 mesh cert\0` from identity owner. |
| `sys/src/libstd_r9/examples/enrollsrv/src/*`, `enroll/*`, `meshsetup/*`, `domctl/*`, `r9-rebuild/*`, `tools/r9term/*` | enrollment/credential/issuer/CRL/userdir bytes | WP2/WP3 canonical generators and regenerated fixtures; no old-state opening. |
| `port/src/mesh/certified.rs`, `exportfs/certified.rs`, `sys/src/libstd_r9/examples/cpusrv/*` | canonical identity/grant/CRL bytes through `crypto::identity` / `noise_ik::v2` | WP4 root Noise API, canonical grant bytes, canonical fixture regeneration. |

---

## 4. Test, example, and fixture files using legacy APIs

The per-crate rows above include inline test modules. Standalone test/fixture files
that also need updates or deletion:

- `crypto/tests/{cert,cert_chain,crl,noise_ik}.rs` — legacy API pins; keep until
  WP4/WP6 deletion, then replace/remove; `crypto/tests/identity*.rs` — helper imports
  and canonical vectors.
- `crypto/examples/is5_crl.rs` — helper import; canonical CRL output.
- `fossil/tests/rbac.rs` — helper-only `DalekEd25519`, `Ed25519Signer`,
  `hash_auth_domain` from `crypto::cert`; switch to `crypto::key`/`mac` with WP3
  policy fixtures.
- `port/tests/aead_exportfs.rs`, `port/tests/exportfs_rbac_reclaim.rs` — legacy
  cert/CRL/grant fixtures.
- `sys/src/lib/r9-identity-store/{src/tests.rs,tests/custodian.rs}` — helper imports
  and canonical store/identity fixtures.
- `sys/src/lib/r9-rbac/{src/membership/writer/tests.rs,tests/membership.rs,tests/quota.rs}`
  — helper imports and WP3 fixtures.
- `sys/src/libstd_r9/examples/{cpusrv/tests/role_inversion.rs,crlsync/src/tests.rs,domctl/tests/qr_draw_e2e.rs,domctl/tests/rbac_domctl_gates.rs,domctl/tests/rbac_membership.rs,enroll/src/tests.rs,enroll/tests/offline_v2.rs,enrollsrv/src/namespace.rs,enrollsrv/tests/issue_v2.rs,factotum/src/login/tests.rs,factotum/src/meshkey_tests.rs,factotum/src/noise_ik_tests/chain.rs,factotum/src/proto/noise_ik_v2/tests.rs,factotum/tests/*,factotum/src/vault/v2/tests.rs,fossilsrv/tests/handler.rs,meshsession/src/{crl_tests.rs,tests.rs},meshsetup/tests/{cli.rs,provisioning.rs},migctl/tests/drain.rs,nettools/src/remote/exec/tests.rs,r9-rebuild/tests/lb2.rs,roadssrv/tests/{frost.rs,roadssrv_gates.rs,vfs.rs}}`
  — regenerate canonical credential/CRL/grant/migration fixtures and remove old
  constants; no production decoder may accept old bytes.
- `tools/perm-suites/src/fixture.rs` — legacy cert/CRL/RBAC fixture; regenerate.
- `tools/r9term/crates/r9term-desktop/tests/{enrolled.rs,enrolled_cpusrv.rs}`
  and `tools/r9term/crates/r9term-proto/tests/enrollment_v2.rs` — regenerate canonical
  desktop/proto fixtures.
- `tools/r9term/crates/r9term-proto/src/enrollment_v2/qr.rs`,
  `sys/src/libstd_r9/examples/enrollsrv/src/*` and other files in the tables above
  with embedded `#[cfg(test)]` blocks — update helper imports and fixtures together
  with their production consumers.

---

## 5. Non-Rust references and fixtures to update downstream

Not Rust API consumers, but they embed old labels/magics/selectors and will fail
WP6 no-compatibility/gate checks:

- Nix/configuration: `nix/modules/r9/{security-mesh.nix,boot-storage.nix,programs-users.nix}`,
  `nix/gates/{auth-x64.nix,boot-r9-bootstrap.sh,boot-r9-bootstrap-x64.sh,cpu-session-x64.sh,smoke-r9-auth-x64.sh}`,
  `gates/nix/auth-x64.nix`, `gates/mesh/{two-vm-l2-b.expect,two-vm-l2-common.tcl}`,
  `xtask/manifests/{arm64,amd64}/{bootfs,suite}.toml`, `xtask/src/main.rs`,
  `scripts/kvm-evidence.sh` — remove `noiseIkV2`/`vaultVersion`/old profile selectors,
  regenerate beacon/discovery/CRL/identity fixtures through canonical generators.
- Committed fixtures: `xtask/fixtures/desktop/mesh/*` (`glenda.vault`, `login.keys`,
  `revoked.roar`, `users`, `users.sig`), enrollment/RBAC/discovery fixtures and
  generated wiki/docs references — regenerate in WP2/WP3/WP5/WP6; do not convert old
  bytes in place. Documentation pages tracking old labels are WP7 scope (for example
  `docs/mesh/*`, `docs/protocols/9p2000-aead.md`,
  `docs/architecture/{security,live-process-migration}.md`,
  `docs/r9-mesh-service-discovery.md`, `HowItWorks.md`).

---

## 6. Recommended dependency-ordered follow-up

1. **Before deleting `cert.rs` / fixed `noise_ik` re-exports:** switch every
   Helper-only import above to `crypto::key` / `crypto::mac`. At minimum this covers
   `crypto/src/identity/{credential,directory,revocation}.rs`, `identity.rs`,
   `noise_ik/v2.rs` + tests, identity tests, `fossil/tests/rbac.rs`,
   `r9-identity-store`, `r9-pkgstore`, `r9-rbac` memberships, `r9-roads`, and the
   various `domctl`/`cpusrv`/`factotum`/`r9term` helper imports.
2. **WP2:** migrate issuance/enrollment/servers/clients/vault/meshsetup/domctl and
   legacy `userdir` consumers off `MeshCert`, `SignedCrlHeader`/`RoaringCrl`, and
   legacy `users.sig`; establish canonical `R9ENROL\0`, `R9CRED\0\0`, `R9CRL\0\0\0`,
   `r9 mesh cert\0`, `r9 mesh crl\0`, `r9 mesh users sig\0`, `mesh_id` profiles and
   fixtures.
3. **WP3:** migrate `r9-rbac`, `domctl`, `fossilsrv`, `tools/perm-suites` to canonical
   `R9RBAC\0\0`/`R9GROUP\0`/full-width directory and move helper imports.
4. **WP4:** promote `noise_ik/v2` to `crypto::noise_ik` root, delete fixed Noise
   (`ClientAuthPayload`, `CapGrant`, `InitiatorHandshake`, `ResponderHandshake`,
   `PresentedChain`, fixed `MSG*` and `r9mesh1/2`/`start2` handlers), migrate
   `port`/`cpusrv`/`meshsession`/`factotum`/`r9term`/`r9-identity-transport`, and
   regenerate Noise/grant/transport/migration fixtures.
5. **WP5:** replace legacy beacon/discover/factotum beacon/migctl with
   `crypto::beacon` canonical `MeshBeacon`, credential-bound leaf key at cert
   bytes `144..176`, canonical `VerifiedCrl`, full-width `req_groups` and
   `r9 mesh beacon sig\0`; use the checked `DalekEd25519` path for the 1,168-byte
   max TBS and PoP `r9 mesh beacon key pop\0`.
6. **WP6:** delete legacy `crypto/src/cert.rs` protocol code, legacy `crl.rs`
   decoders, `userdir.rs` legacy codecs, fixed `noise_ik.rs` types, and all helper
   re-exports; run the no-compatibility source audit and regenerate every committed
   fixture/document reference.
