# ID-SCALE — mesh identity scaling before K-L2

**Status:** planned by owner direction, 2026-12-17. **Blocks:** final K-L2 identity ABI, identified snapshot v3 layout, kernel integration and live migration. The session lifecycle decisions in [LOGIN-MESH-DESIGN.md §10](LOGIN-MESH-DESIGN.md#10-kernel-needs-portsrc-owner-approval-required) stand. `proposal/kl2-principal` at `76137fc2` is a behavioural prototype; do not apply its kernel patch as the final layout.

## Required outcome

Carry domain-scoped 64-bit principal UIDs and certificate serials from issuance through authorization, revocation and migration. Support named group memberships above bit 63. Preserve the 128-bit domain hash and the independent 128-bit per-login SID. Two sessions using the same certificate must still be independently detachable and terminable.

Do not widen unrelated PIDs, file descriptors, role numbers or transport-local handles by association. Keep membership distinct from user identity, certificate issuance and session lifetime. A membership change must not silently change the meaning of a SID.

## Baseline and boundaries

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
| **IS-0 — contract and compatibility** | Inventory above | Trace one local and one federated identity from creation to revoke. Pin current encoded fixtures, all sentinel values and every narrowing boundary. Decide the formats below and publish old/new reader and writer expectations before changing producers. |
| **IS-1 — identifiers and issuance** | IS-0 | Shared UID/serial types, checked text and binary conversions, non-overlapping authority ranges, crash-safe allocation and explicit exhaustion. Preserve old directory ownership and federated mappings. |
| **IS-2 — revocation** | IS-0 | 64-bit serial and UID sets, signed CRL codec, issuer and consumer updates. Compare wire bytes, peak decode memory and membership cost for sparse and dense inputs against the old format. |
| **IS-3 — group membership** | IS-0 | Signed group representation, policy and directory support, delegated intersection and provider ceilings. Exercise named `import` outside the first 64 groups. |
| **IS-4 — end-to-end consumers** | IS-1, IS-2, IS-3 | Versioned mesh certificates and grants, enrollment, factotum, RBAC, Roads, CPU/export/import, kernel checks and client interoperability. Regenerate test fixtures and measure handshake, image and archive sizes. |
| **IS-5 — K-L2 handoff** | IS-4 | Updated K-L2 review diff plus v3 golden vectors using the same identity types. Verify all exit criteria below and record results in [TRACKER.md](TRACKER.md). Only then resume K-L2 final review. |

IS-1 through IS-3 can proceed independently once IS-0 settles their interfaces. Keep `port/src` work on review branches and present the diffs before integration. IS-5 validates the revised prototype; it does not require K-L2 to have landed first.

## Format decisions for IS-0

- **UIDs:** specify local, federated, node and anonymous ranges, including the old high-bit projection and anonymous sentinel. Preserve the meaning of existing records by source version and domain/provider, not by blindly zero-extending every value. Persist or explicitly translate old federated mappings; reject collisions rather than combining principals.
- **Serials and CRLs:** evaluate a Roaring64-style high-32 directory of low-32 containers, with canonical ordering, explicit size limits and separate serial/UID namespaces. Define how the last serial is allocated without a wrapping watermark. Preserve the CRL sequence, epoch floor and issuer scope through conversion.
- **Groups:** evaluate retaining the inline low 64 bits plus an authenticated sparse extension against a signed set reference. Specify canonical group IDs, names, policy version, payload limits and offline availability. Bind the complete effective membership to the verified identity. Never authorize from a group name alone or discard high groups, deny rules or delegation limits. Do not expand every fork or packet into a copy of the full set.
- **Compatibility:** assign versions per artifact, not one global version. Keep old signed bytes verifiable as issued. Update readers before writers. A legacy peer may receive only a losslessly representable identity and policy; otherwise refuse explicitly. Prevent rollback to stale revocation or policy state. Keep v1/v2 snapshots for local diagnostics only; reserve v3 for the finalized identified format.

## Exit criteria — all required before K-L2 finalization

- [ ] Golden vectors cover zero/reserved values, `2^31`, `2^32−1`, `2^32`, `2^32+1`, the chosen 64-bit endpoints and overflow. Two identities or serials sharing their low 32 bits stay distinct through login, lookup, authorization, reclaim and revocation. Test restart at an allocation boundary.
- [ ] Local, federated and anonymous records retain their meanings after conversion. Identical numbers in separate domains remain independent. Old/new fixture tests cover compatible reads, explicit refusals and rollback.
- [ ] Groups 0, 63, 64 and a sparse high group work across issuance, delegated restriction, RBAC and import. A missing or invalid extension never enables exports. Low-only policies retain their previous results.
- [ ] Sparse and dense CRLs revoke the intended UID or serial across the 32-bit boundary; malformed, duplicate, oversized and stale data are refused. Record actual memory, wire and timing results alongside the agreed bounds.
- [ ] Re-run host tests, fixture generation and architecture checks. Record serial QEMU evidence for desktop login, CPU/import and revocation, plus x64 CI for kernel changes. Identify any client that must upgrade before rollout.
- [ ] Revised K-L2 prototype proves two SIDs on one wide identity survive detach/reattach independently, logout affects only one, and domain revocation covers both. Snapshot v3 preserves full identity and SID, rejects anonymous/`none` and mismatched membership, and requires destination chain verification and a one-use migration grant before installation. Record the revised diff and evidence; the earlier 91 tests are a baseline only.
