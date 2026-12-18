# ID-SCALE — mesh identity scaling before K-L2

**Status:** IS-4/IS-5 and the approved K-L2 login, v3 snapshot, ARM64 register-only restore and viewer changes are integrated on the feature branch. See [the handoff and measured scope](IS5-HANDOFF.md), [identity envelopes and operating limits](IDENTITY-WIRE.md) and [set contract](../../ds/IDSET64.md). The deployment remains isolated. `proposal/kl2-principal` at `76137fc2` is superseded; its 32-bit layout must not be installed.

## Required outcome

Carry full-width identities and one group-set representation from issuance through authorization, revocation and migration. Preserve the 128-bit domain hash and independent 128-bit per-login SID. Two sessions using the same certificate must still be independently detachable and terminable.

Do not widen unrelated PIDs, file descriptors, role numbers or transport-local handles by association. Keep membership distinct from user identity, certificate issuance and session lifetime. A membership change must not silently change the meaning of a SID.

## IS-0 owner decisions

| # | Decision | Required behaviour |
|---|---|---|
| 1 | 64-bit group IDs | A group is `(domain, gid: u64)`. IDs 0, 63, 64 and higher have identical semantics. A GID is not a bit position. |
| 2 | Shared adaptive sets in `ds/` | Membership, revoked UIDs and revoked serials use the same generic 64-bit set implementation. Keep typed domain and issuer boundaries outside it. |
| 3 | One membership set | Remove the low-64 mask and split-extension design everywhere, including configuration, CLI, fixtures, policy ceilings, wire grants and kernel checks. No parallel mask API, even for small sets. |
| 4 | Clean adoption | No deployed domains exist. Change producers and consumers together, regenerate all fixtures and reject obsolete formats. No converters, dual readers, compatibility flags or downgrade path for identity or revocation. |
| 5 | Signed digest and bundled set | The signed certificate commits to the canonical group-set bytes by digest. Bundle those bytes with the credential, including the canonical empty set. Verify before use; offline login requires no group lookup service. |
| 6 | One canonical codec in `ds/` | Both membership and revocation use ordered buckets and deterministic array, bitmap or run containers. Choose the smallest valid encoding by byte cost with a fixed tie-break. |
| 7 | Explicit principal namespace | A principal is `(authority_domain, uid: u64)`. Anonymous is a distinct variant. No high-bit partition, numeric anonymous sentinel or truncated hash mapping. Use explicit local mappings when necessary. |
| 8 | Issuer-local serial counters | A certificate is `(domain, issuer_id, serial: u64)`. Each issuer allocates independently and persists its own counter. Equal serials under different issuers are ordinary. |
| 9 | Stable issuer identity | Each domain assigns a non-reused 128-bit issuer ID to each authority, including the root. A signing-key change preserves this ID, counter and revocation history. A key ID selects a signing key, never a serial namespace. |
| 10 | Offline enrollment | Transfer a complete file and scan a separate verification QR. Keep online invitations as a single ticket QR. Never omit memberships to fit a QR. |

### Shared `ds/` implementation contract

The [IdSet64 / R9IDSET1 specification](../../ds/IDSET64.md) defines the shared API, exact bytes, bounded decoder, group commitment and conformance cases. [Eleven host vectors](../../ds/vectors/idset64.rs) are independent of the future IS-DS codec. Test their signed-input commitments with `cargo test -p crypto --test idset64_vectors`.

- Add a general-purpose `no_std + alloc` 64-bit integer set to `ds/`. A sorted sparse directory indexes the high 32 bits; each populated bucket holds the low 32 bits. Reuse or factor the small-set implementation in [`ClientSet`](../../ds/src/clientset.rs): empty, singleton, up to four sorted inline IDs, then [`RoaringBitmap`](../../ds/src/roaring.rs). No lease-specific operations in the identity API. Keep existing `ClientSet` behaviour and layout guarantees for its current users.
- Build large sorted inputs by container rather than repeatedly applying `insert_compact`. Reuse Roaring's union, intersection and difference and [`setops`](../../ds/src/setops.rs) dispatch. Provide ordered iteration, membership, cardinality and a bounded canonical decoder. Require no allocation for `contains`. Recheck scalar/SIMD equivalence and retain the kernel SIMD guard. The external `roaring` crate remains a host-only test oracle.
- In-memory optimization must not determine signed bytes. Identical sets built in different orders, promoted then shrunk, or run-optimized must encode identically. Encode low-32 values by high-16 container key and low-16 values. Reject duplicate or unordered keys, empty buckets, invalid runs, noncanonical choices, inconsistent lengths and trailing bytes. Check counts and resource bounds before expanding data.
- `ds/` owns storage, algebra and the deterministic set codec. `crypto/` owns signed envelopes, digest checks, issuer binding and CRL freshness. RBAC owns group names, mappings and policy. Replace `crypto::cert::RoaringSet`'s independent sorted-vector/codec path with the shared implementation. Use the same `ds/` source from standalone userspace crates and kernel builds; check Cargo and Nix source closures. No reverse dependency from `ds/` to mesh code.

### Authority and transport boundaries

- The domain CRL carries a domain-wide revoked-UID set and a directory of **issuer ID → revoked-serial set**. Authenticate the directory and sets together. Resolve each certificate's issuer ID from its verified chain. A leaf's serial belongs to its issuing sub-CA; the sub-CA certificate's own serial belongs to its parent. Never flatten these into a domain-wide serial set. Preserve sequence and epoch-floor checks.
- Keep the certificate's **granted** set distinct from the **effective** set after delegated limits and local policy. Verify each bundle, intersect ceilings within the correct namespace and explicitly project foreign groups before applying local policy. A signed directory maps `import` to a GID; it does not authorize the caller. Test `contains(gid)` on the verified effective set. A missing or invalid bundle is not an empty grant.
- Share immutable verified sets across local processes rather than copying them at every fork. A digest or local handle is not standalone authority. Remote consumers need the matching authenticated bytes; never transmit a process-local handle as a portable identity. Bind the full certificate reference and effective membership commitment wherever a grant or handoff relies on them.
- K-L2 self logout remains SID-scoped. Administrative revocation selects `(domain, uid)` or `(domain, issuer_id, serial)`; a bare serial or `(domain, serial)` is ambiguous and must be refused. Carry the issuer ID, SID, full UID, serial and membership commitment through the reviewed v3 design. Recalculate sizes; the prototype's 64-byte trailer is not a constraint.

## Baseline and boundaries (pre-cutover inventory)

| Surface | Current contract | Deliverable |
|---|---|---|
| `crypto/src/cert.rs` | `MeshCert` v1 is 152 bytes; serial and UID are four bytes each, group mask eight. `VerifiedChainOutcome` also carries parent identity. | Versioned certificate, chain and verifier fixtures, including delegated authority limits. |
| `crypto/src/cert.rs`, `ds/src/roaring.rs` | `RoaringCrl` has separate serial and UID sets. Its `RoaringSet` implements its own portable encoding; changing the kernel bitmap alone will not change CRLs. | Independently versioned signed revocation format and bounded 64-bit lookup. |
| `sys/src/libstd_r9/examples/{domctl,enroll,enrollsrv,factotum,meshsession}` | Enrollment's `cert_signer.rs` has an `AtomicU64` counter but a `u32` partition ceiling, persistent watermark and sub-CA serial/key-ID coupling. | Full-width allocation, CLI parsing, signed directory and enrollment records, publication, refresh and recovery. |
| `sys/src/lib/{r9-rbac,r9-roads}`, `domctl/src/rbac_compile.rs` | A high bit separates federated UIDs; `0xffff_ffff` means anonymous. Fixed records and derived local IDs use 32 bits. `LegacyGroups64` is a mask; explicit roles and scope rules are separate. | Versioned mappings, collision handling, provider ceilings, group projection and policy compilation. |
| `crypto/src/noise_ik.rs`, `port/src/{exportfs,fid,reclaim_batch}.rs` | The 48-byte `CapGrant` has four-byte UID and serial fields. Some paths distinguish `client_id` from the principal; others equate them. | Versioned peer exchange, capability inputs and ownership checks. Classify each handle before choosing its width. Include CPU/import, r9term and Android consumers. |
| K-L2 review diff, `port/src/{migration_wire,proc_mig}.rs`, `migd` | The draft v3 trailer and principal text parser still assume `u32` IDs and a single mask. | Rebase the proposal on the shared identity contract; update text, selectors, snapshot framing and destination validation together. |

## Work sequence

| Step | Depends on | Completion evidence |
|---|---|---|
| **IS-0 — contract and clean cutover** | Inventory above | Complete the byte layouts, limits and vectors below. Trace one local and one federated identity from creation to revoke, including every narrowing boundary. |
| **IS-DS — shared 64-bit sets** | IS-0 | Implement the adaptive buckets, bulk builder, set operations and canonical codec once in `ds/`. Publish reference bytes and cost measurements for small, sparse, dense and contiguous sets. |
| **IS-1 — identifiers and issuance** | IS-0 | Shared UID, GID, issuer and serial types, explicit mappings, checked conversions, crash-safe issuer-local counters, rotation and exhaustion. |
| **IS-2 — revocation** | IS-DS, IS-1 types | Signed domain UID and issuer-indexed serial sets; issuer and consumer updates. Compare wire bytes, peak decode memory and membership cost for sparse and dense inputs against the old format. |
| **IS-3 — group membership** | IS-DS, IS-1 types | Digest-bound bundles, policy and directory support, delegated intersection and provider ceilings. Exercise named `import` with a GID above `2^32`. |
| **IS-4 — end-to-end consumers** | IS-1, IS-2, IS-3 | Versioned mesh certificates and grants, enrollment, factotum, RBAC, Roads, CPU/export/import, kernel checks and client interoperability. Regenerate test fixtures and measure handshake, image and archive sizes. |
| **IS-5 — K-L2 handoff** | IS-4 | Updated K-L2 review diff plus v3 golden vectors using the same identity types. Verify all exit criteria below and record results in [TRACKER.md](TRACKER.md). Only then resume K-L2 final review. |

IS-DS and IS-1 can proceed in parallel. IS-2 and IS-3 can then share those foundations. Keep `port/src` work on review branches and present the diffs before integration. IS-5 validates the revised prototype; it does not require K-L2 to have landed first.

## IS-0 handoff

- [Identity wire draft](IDENTITY-WIRE.md) §§1–7 covers issuance and rotation, typed callers, certificate and CRL signatures, grant and RPC framing, offline enrollment, RBAC, migration and narrowing boundaries. [Reference vectors](../../crypto/tests/identity_envelopes.rs) pin certificate, CRL and offline file/QR bytes.
- [Budget evidence](IDENTITY-WIRE.md#8-budgets-and-evidence) includes the largest serialized envelopes and a reproducible `ds/` storage baseline. Validate peak decode cost and concurrent publication on actual targets before enabling new writers. Transport segmentation and the offline file path are implementation requirements, not delivered by these fixtures.

## IS-5 handoff and K-L2 integration

The [handoff record](IS5-HANDOFF.md) supersedes the early prototype and historical status below. It covers the approved native adapter, v3 vectors, target-side checks, host client interoperability, live SID lifecycle and a real two-guest register-only continuation. Default cutover, actual managed-device validation and general process restore are outside this isolated exercise.

## IS-4 consumer checkpoint — 2026-12-17

The [activation runbook](IS4-ACTIVATION.md) covers the independent witness operator `a16eaa76`, resident Factotum profiles `3354417d`, the explicit listener and clients `1553bc4e`, and the mounted guest TCP check `3e14886b`. The approved [kernel binding](IS4-EXPORT.md) landed at `5fe2ee40`. The [guest gate](IS4-GUEST.md) exercises the actual dedicated loopback services. Production activation, operator-controlled custody and witness distribution, device interoperability and the native kernel adapter remain outstanding. No IS-5 cutover yet.

`0a1d7189` adds a [separately signed witness](IS4-PUBLICATION.md#independent-witness-and-protected-directories) with private storage, monotone recovery and a portable receipt. `7c3474e3` and `36d571d5` provision role-bound route keys for verified gateways and require independent receipts before acknowledging the outbox. `95900b43` integrates signed updates and v2 Noise with the live CPU/import service owner. `d52fa934` tests rollback after a newer receipt arrives before the CRL. Host suites passed: identity store 12, cpusrv 55, enrollsrv 30. The dedicated guest gate verifies active and detached revocation, denial, teardown, process restart and cold boot. The public listener, protected provisioning infrastructure and coordinated desktop, kernel and external client cutover remain open before IS-5.

`868e083d` adds a [bounded CPU/import registry](IS4-ADMISSION.md#bounded-service-owner) for active and detached logins. `0240d6ca` connects durable expiry to the [authenticated authority handoff](IS4-PUBLICATION.md#authenticated-outbox-handoff). Socket tests cover selective teardown after a real local Noise exchange and delivery between separate disk stores, including replay and independent acknowledgement. Tests: cpusrv 54, enrollsrv 30; both passed strict Clippy and cpusrv built for ARM64 and x86-64.

`ba28d3ce` adds [durable host enrollment](IS4-ISSUANCE.md#durable-host-enrollment-owner-2026-12-17). The gateway owner compares each independently accepted CRL snapshot with live publication, persists pending records before delivery, and recovers activation and expiry across restart. The issuer has a separate ledger witness adapter, and gateways can share a domain's ticket book. The [expiry publisher](IS4-PUBLICATION.md#enrollment-expiry-publication) consumes issuer-qualified references while retaining existing UID and serial revocations. Tests: domctl 35, enrollsrv 30, enroll 16, identity store 11. This supersedes the in-memory-only checkpoint below.

`f3a6272f` combines [witnessed issuance and confirmation](IS4-ISSUANCE.md), [protected provisioning](IS4-PROVISION.md), [certified Noise](IS4-NOISE.md) and [CPU/import admission](IS4-ADMISSION.md). `LoginVault::begin_dial` and `PendingDial::finish` use the resident credential without exporting its static secret. Both calls verify the selected gateway, and a replacement or logout invalidates the pending dial, even after unlocking the same credential. `View::authorize_noise` rechecks the local peer and service against the witnessed snapshot before issuing a grant. `respond` independently checks the resulting identity and effective set before returning Msg2. Tests exercise a revocation received between the profile's snapshot and the authorization decision.

Host suites: crypto 142, Factotum 94 (one ignored), cpusrv 52, enroll 16, enrollsrv 27, domctl 35, meshsession 37, identity store 10. ARM64 and x86-64 default guest programs built for Factotum, cpusrv, enroll, enrollsrv and domctl. The opt-in paths are not a default or live deployment. Still required: production witness and spent-ticket storage, recovery for pending activations, protected entropy and profile selection, PSK distribution, operator provisioning/UI, target durability, live rechecks and teardown, and coordinated kernel/client selection. Keep K-L2 on hold until the exit criteria below are met.

`2d58982a` combines the [publication store](IS4-PUBLICATION.md), [Factotum consumer](IS4-FACTOTUM.md), [file enrollment](IS4-CLIENTS.md) and [segmented transport](IS4-SEGMENTS.md). Both factotum and meshsession use the standalone framing crate. Host checks: 219 passed and 1 ignored across factotum, meshsession, enroll, cpusrv and domctl with `invite-v2`; 10 store tests and 5 framing tests passed. ARM64 and x86-64 `cargo xtask std` builds passed for factotum, enroll, cpusrv and default domctl. The new domctl producer is a host feature.

The [offline integration test](../../sys/src/libstd_r9/examples/enroll/tests/offline_v2.rs) scans the rendered QR, stages the exact public companion, adds a synthetic protected vault in the test directory, unlocks through Factotum, distinguishes GID `4294967297` from 1, then verifies that a new signed CRL rejects that specific issuer-qualified leaf. This does not exercise live provisioning. Still required: independent checkpoint and rotation wiring, target storage guarantees, protected provisioning and companion publication, local-only stale-CRL handling, a real variable-length Noise verifier behind the segmented callbacks, online claims, consumer selection and target integration. No fallback to v1 on v2 failure.

## Integration record — 2026-12-17

- **IS-1:** `06c268b2` [identity and credential verification](../../crypto/src/identity.rs); `50b67663` and `b563bcc0` [issuer registration and typed serial reservation](../../sys/src/lib/r9-issuer/README.md). The issuer suite passed 11 tests including restart above `u32::MAX` and key rotation. Verify target locking, replacement and sync guarantees and supply an independent trusted checkpoint before using allocated serials in production.
- **IS-2:** `70e5d7d7` [issuer-qualified signed lists](../../crypto/src/identity/revocation.rs) add complete verification, sequence/epoch admission and a fresh snapshot for credential checks. The full crypto suite passed 129 tests. Durable publication and live rechecks still need wiring.
- **IS-3:** `39e99272` [policy membership](../../sys/src/lib/r9-rbac/src/membership.rs) resolves verified local and foreign identities with explicit projection and provider ceilings. 15 RBAC tests passed. `R9GROUP1` in the signed policy arena is provisional. Agree on the signed-directory/compiler boundary before cutover; role/scope grants are separate.
- **Builds:** updated 34 standalone lockfiles for `crypto → ds` and 17 locks including the root for `r9-rbac → ds`. Locked offline metadata, `cargo xtask check` and host integration checks passed. No production consumer switch, kernel approval or live certification is implied by library results.
- **IS-4, first integration:** `f2639d56` [signed directory and policy writer](IS4-GROUP-DIRECTORY.md) binds the exact R9US v2 sequence and digest to a signed membership policy. Verified UID `9007199254740993`, import GID `4294967297`, and refusal of low-bit aliases. `bd716e3b` [enrollment codec](IS4-ENROLLMENT.md) verifies online and offline bundles. Combined branch `1b75628a` passed 36 r9term-proto tests and both domctl membership tests; shared crypto checked on both bare-metal targets. `R9GROUP1` remains provisional. Durable publication, target storage, role/scope enforcement and live consumers are still required.

## Exit criteria — all required before K-L2 finalization

- [ ] Golden vectors cover zero/reserved values, `2^31`, `2^32−1`, `2^32`, `2^32+1`, the chosen 64-bit endpoints and overflow. Two identities or serials sharing their low 32 bits stay distinct through login, lookup, authorization, reclaim and revocation. Test restart at an allocation boundary.
- [x] Differential-test the shared set against `BTreeSet<u64>` and the host Roaring oracle. Cover 4→5 entries, high-32 bucket boundaries, sparse IDs, dense chunks, runs, removals and set algebra. [Host tests](../../ds/tests/idset64.rs) and [measurements](IDENTITY-WIRE.md#is-ds-decoder-measurement).
- [x] Same UID in two domains and same serial under two issuers stay distinct. Revoke only issuer A's serial 42; B's 42 remains valid. Rotate A's signing key, restart and confirm A's counter advances and its revoked 42 stays revoked. Reject the old encodings. See the issuer restart/rotation suite and `serials_stay_issuer_local_across_rotation_and_restart`.
- [ ] Groups 0, 63, 64 and a GID above `2^32` work through the same API across issuance, delegated restriction, policy and import. Missing, altered or substituted bundles never enable exports. A verified empty set grants no group membership. Audit every interface for remaining mask-only paths.
- [x] Sparse and dense CRLs revoke the intended UID or serial across the 32-bit boundary; malformed, duplicate, oversized and stale data are refused. [Measure wire size, memory and timing](IS5-HANDOFF.md#crl-measurement).
- [ ] Re-run host tests, regenerate fixtures and check architecture builds. Record serial QEMU evidence for desktop login, CPU/import and revocation, plus x64 CI for kernel changes. Exercise every supported client on the new formats.
- [x] Revised K-L2 prototype proves two SIDs on one wide identity survive detach/reattach independently, logout affects only one, and domain revocation covers both. Snapshot v3 preserves full identity and SID, rejects anonymous/`none` and mismatched membership, and requires destination chain verification and a one-use migration grant before installation. [Diff and evidence](IS5-HANDOFF.md).
