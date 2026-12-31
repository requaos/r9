# Decision record

> **Status:** Current guide to durable and superseding decisions.
> **Verified against:** 2026-12-28 canonical mesh and RBAC cutover source and the full-parity export/rexec continuation source.
> **Scope:** Summaries with links to the authoritative dated records, not replacements for owner decisions.

r9's decisions change through dated, explicit supersession rather than silent edits. Current behavior must still be checked against code.

## Canonical mesh and RBAC cutover

On 2026-12-28 the owner approved a clean pre-beta break to one canonical implementation of mesh identity, enrollment, Noise, discovery, and RBAC:

- There are no supported legacy or interim encodings, compatibility aliases, dual decoders, auto-detection paths, fallback profiles, or conversion tools. Old encodings fail closed and deployed pre-beta state must be re-provisioned.
- `MeshBeacon` is the only discovery beacon type and `R9BEACON` is its only accepted frame encoding. The canonical `R9MC` leaf certificate binds the Ed25519 beacon signing key; discovery admission uses a full-width `IdSet64` `req_groups` subset as a pre-filter only, and service authorization happens after canonical Noise authentication and RBAC/grant checks.
- Mesh identity uses full-width IDs and canonical sets: certificates (`R9MC`), credentials (`R9CRED\0\0`), directory signatures (`R9US`), CRLs (`R9CRL\0\0\0`), grants (`R9GRANT\0`), login/migration blocks (`R9LOGIN\0`), and `R9IDSET\0` sets. Enrollment uses `R9ENROL\0`, `R9QR\0`, `r9enroll://` URIs, and `R9POP\0\0\0` proof; protected Factotum profiles use `mesh_id` with digest-named credential companions.
- RBAC has one unified full-width policy image, `R9RBAC\0\0`, combining membership, role/scope rules, explicit principals and projections, and quotas in fixed sections with a full `u64` policy sequence. Narrow ID/mask policies and separate quota extensions are gone.
- Discovery beacon, identity, RBAC policy, CPU clone reply, Roads activation, migration identity, and telemetry remain independent protocol namespaces, not versions of one general mesh protocol.

Host tests cover the canonical codecs, offline enrollment and guided provisioning flows, unified RBAC, beacon/discovery logic, transport, and Factotum paths. Composed and QEMU discovery gates, minimega suites, and physical hardware runs have not been re-executed against the canonical artifacts and remain pending. Supporting rationale and the frozen bytes are in the [canonical mesh and RBAC plan](../../.planning/CANONICAL-MESH-RBAC-PLAN.md), [frozen canonical contract](../../.planning/CANONICAL-MESH-RBAC-CONTRACT.md), and [cutover execution record](../../.planning/CANONICAL-MESH-RBAC-EXECUTION.md).

## Full-parity export and remote-exec direction

On 2026-12-28 the owner approved the [full-parity export and remote-exec plan](../../.planning/CANONICAL-EXPORT-REXEC-FULL-PARITY-PLAN.md) and its OD-1–OD-15 recommendations. This owner direction **postdates** the canonical cutover's legacy deletion and execution record; it does not retroactively authorize that deletion, does not rewrite the historical execution record, and explicitly rejects the restricted read-only home-subtree export and fail-closed `rx`/`rexexec` stubs as completion of parity. The frozen interface rules are in the [contract addendum §9](../../.planning/CANONICAL-MESH-RBAC-CONTRACT.md), and implementation/evidence are appended to the [execution record](../../.planning/CANONICAL-MESH-RBAC-EXECUTION.md).

- **Arbitrary-root export control:** `#m/ctl export` requires explicit `root=<absolute-path>` (including `root=/`) and accepts ordered, single-instance `mode=ro|rw` (default `ro`) and `telemetry=none|mesh` (default `none`). Missing, duplicate, misplaced, unknown, or extra operands, no-root forms, and legacy export forms fail before announce without listener side effects; `telemetry=mesh` installs only the registered read-only projection and never shadows real `/net/mesh` or creates a synthetic `#m/ctl`.
- **Namespace and writable FID VFS:** `NamespaceBlueprint` is an immutable snapshot of the caller-visible mount topology with provenance metadata only; it never copies a backend `Mnt`/`FID` or uses `Pgrp::deep_copy`. A mapped-user worker enters mapped-user custody and reconstructs fresh `slash`, `dot`, and `Pgrp`, replaying local binds and reproducible device mounts in blueprint order and rejecting unproven hostowner-only or unreattachable `DEV_MNT` entries. `ChanVfs` keys mutable open/walk/create/remove/stat state by export FID, never by QID, uses backend identity `(dev, devno, qid.path)` with `qid.vers` excluded from lease identity, preserves independent same-QID FIDs, and implements writable create/remove/wstat/directory/sync/stream operations with explicit permission mappings and transactional failure cleanup.
- **Persistent listener, successors, and rebind:** exports run as a persistent bounded accept loop with at most 32 active connections and per-connection Factotum RPC, credential binding, `ExportSession`/VFS/FID state, and sealed session; only listener-wide trust/publication, quota/lease registries, namespace index, detached registry, telemetry, and status state are shared. Successor publication validates the witness receipt and rollback rules before entering `Reloading`, drains admitted operations as the revocation linearization point, revalidates surviving FIDs under the staged policy, acknowledges write-to-read lease downgrade or fences only the offending writer (bounded 5 s), closes sessions whose credential/origin/mapped/user/membership/leaf/parent/effective-set changed, never widens grants, and fails closed on invalid, stale, rollback, mixed, or missing state. New certified sessions receive an opaque single-use 32-byte resume selector only on `Rattach` via advisory extension bit 10 (`EXT_RESUME_SELECTOR`), distinct from `cap_token`, presentable only on a fresh authenticated rebind `Tattach` and rotated on adoption; detached sessions are retained 300,000 ms and capped at 32 per listener, expiry/replacement clunks FIDs and releases quota/lease/telemetry/VFS/index resources, fresh authentication and full identity matching fence the old writer before adoption, and `LIVE_SWAP` remains separately rejected. **Addendum (2026-12-31, D-26):** the 2026-12-31 direction supersedes the blanket certified `LIVE_SWAP` rejection for the future ticketed `domstate` migration transaction only, while unticketed certified `LIVE_SWAP` remains rejected and prior execution records remain factual.
- **Domain quota, lease, and namespace registries:** quota uses one bounded process-wide `PrincipalMeterTable` per serving authority `(domain[16], issuer_id[16])`, shared by every export under that authority with full origin/mapped/provider identity in owner keys and debt surviving reconnect/rebind; leases use one retained `LeaseHub` per same authority key with `LeaseObjectId { dev, devno, qid_path }`, shared conflicts/fencing/stateless epochs, and policy-driven write-to-read downgrade acknowledgement. Listener-wide coordination uses the bounded `NamespaceIndex` (32 connections × 1024 FIDs) and exclusive `RenameGate` for rename/scope transitions so all affected FID metadata installs atomically.
- **Canonical `rx`/`rexexec`:** `rexexec` runs as a per-call service on fds 0/1 under `listen` on TCP 17009 using canonical protected-profile raw `r9mesh\0\0` transport, `Service::Rexec`, raw aname `rexec`, required `cpu_access`, and the existing `cpu` protected-profile kind; `import` alone never authorizes shell execution. Strict client/server CLI and configuration reject legacy, duplicate, unknown, stale, and malformed forms. The sealed application records remain CMD 1, STDIN 2, STDIN_EOF 3, STDOUT 4, STDERR 5, and EXIT 6 with a 65,536-byte individual body ceiling and exact 4-byte signed little-endian `i32` EXIT, one CMD per connection, and no automatic replay. A fixed mapped service account is verified before `newns` and spawn; `rx -l` is only a claimed-name assertion and `capuse` is never called. Each call uses `newns(mapped_user)`, `RFNOLEGACY`, `/bin/rc -lc`, and per-session child/process-group ownership with revocation hangup. Listener supervision caps active children at 32, reaps/backpressures before accept, enforces a handshake watchdog over blocked handshakes, and redirects fd 2 to a restricted append-only sink so pre-auth errors, `newns` diagnostics, and logs never enter the sealed network stream; child stderr appears only as STDERR records. The server enforces mandatory per-packet and idle witnessed-publication/CRL guards, while the client claims no independent CRL guard unless its handoff returns one with real trusted freshness inputs, and no process quota is fabricated from FID/byte/stream meters.
- **No legacy or fallback:** no legacy seam, fixed-Noise path, old decoder/alias, `capuse` user switch, anonymous/node/empty-credential downgrade, automatic replay, or fallback is restored. Canonical identity, credential, CRL, grant, RBAC, Noise, storage, and existing transport encodings remain unchanged except the separately signed 32-byte detached-session resume selector required by OD-12. The restricted read-only home-subtree export and fail-closed `rx`/`rexexec` stubs are not completion and are not fallback endpoints.

Implementation and host verification are recorded in the execution record and [status and roadmap](status-and-roadmap.md). The created canonical export/rexec host loopback gate passed fresh fixtures and all selected suites in its 2026-12-28 run (`ALL STAGES PASS`), so QEMU/minimega/physical venues and final owner review remain the open evidence boundaries.

## Durable quota, idempotent mutation, and mobility direction

On 2026-12-31 the owner settled the review's open items as decisions D-17 through D-31 ([owner decisions D-17 through D-31](../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-CONTEXT.md)), and `06-16` froze them as the durable quota, idempotent mutation, and mobility contract in the [design plan](../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-D17-D27-PLAN.md), the [domstate contract](../mesh/domstate.md), and the related protocol, quota, discovery, migration, and golden-vector documents. These are frozen contracts; production implementation and live evidence remain pending.

- **Replicated aggregate domain allowance.** One allowance spans every serving node of a domain, held in the replicated `domstate` service and delegated to nodes as time-bounded local leases, so the data path makes no per-charge service call. There is at most one outstanding lease per owner per serving node; a spent or expired lease fails closed for new data operations until quorum-backed renewal (control remains exempt, with no local fallback). FID grants are headroom counted against a domain open-FID total, and bounded crash-liability checkpoints are charged on recovery.
- **Static replicated consensus.** `domstate` uses one Raft-style consensus group per domain with an authority-signed static three-member configuration, quorum two, durable log/snapshots, and a mandatory current-term no-op before a new leader serves. There is no dynamic membership, Byzantine-fault claim, automatic restart of a wiped replica as an empty voter, or FROST operator signing treated as consensus.
- **Operation IDs and durable journals.** Mutations carry `EXT_OPERATION_ID` (extension bit 11) with negotiated `FEAT_OPERATION_ID` (feature bit 6) and a canonical fingerprint, backed by a durable intent/reply journal with two ordered barriers; retries return the stored semantic reply, and recovery uses authoritative backend `reconcile(intent) -> NotApplied | Applied | RetryLater` rather than content comparison or blind replay. An unsupported backend refuses mutation.
- **Whole-compound admission and congestion.** A compound is admitted as a whole script before any side effect, with quota refusal returning status 122 (`COMPOUND_EQUOTA`) and zero effects; congestion shaping enforces all four QoS classes, elastic borrow, and heavy-congestion bulk refusal while control stays unshaped.
- **Certified ticketed `LIVE_SWAP` and BulkPage multipath.** Certified `LIVE_SWAP` is accepted only as a ticketed transaction through `domstate`; unticketed, stale, wrong-node, wrong-principal, revoked, active, or ambiguous batches remain rejected, and plain detached rebind is not `LIVE_SWAP`. Certified `BulkPage` multipath runs only over authenticated `datagram_mesh` routes; Metadata and Control remain single-path and TCP multipath is forbidden.
- **No legacy or fallback seam.** Canonical identity, credential, CRL, grant, Noise, and unified RBAC encodings remain unchanged, and no legacy, local-fallback, or compatibility seam returns.

## System boundaries

| Decision | Current consequence | Authority |
|---|---|---|
| The syscall table is closed. | New functionality uses files, namespaces, `rfork`, bind/mount, and 9P rather than POSIX emulation or ad hoc syscalls. Named exceptions such as the segment family require an explicit decision. | Project and requirements records; [architecture overview](../architecture/overview.md) |
| Native executables are static ELF64. | The kernel loads static ELF64 directly; the former `elf2aout` conversion path was removed. Harvey-era `a.out` remains a compatibility concern, not the native Rust target. | Kernel ELF loader; [self-hosting guide](../development/self-hosting.md) |
| Software cryptographic memory is retired. | Isolation uses hardware MMU mechanisms. PKEY/WRPKRU shadow-frame designs and the old crypto `rfork` flags must not be reintroduced without a new owner decision. | v3.0 compendium and dated 2026-11-25 decision |
| `RFNOLEGACY` is bit 18. | It confines legacy/untrusted-wire behavior; older documents assigning bit 15 or reserving bits 18–20 for crypto are obsolete. | `port/src/rfork.rs` and conflict-resolution record |
| Harvey is read-only and retired in-repo. | Required bootstrap artifacts are carried under `sys/bootstrap/`; Harvey is not a mutable source tree or flake input. External GitHub archival is a separate owner action. | [Harvey retirement record](../history/events/track-p-harvey-retirement.md) and `tools/retire-check/` |
| Native self-hosting and Harvey retirement are separate milestones. | The carried bootstrap supply can retire before or independently of native compiler completion; current requirements record both native self-hosting and in-repo retirement evidence. | [Self-hosting guide](../development/self-hosting.md), current requirements ledger, and `tools/retire-check/` |

## Data and cryptography

- **Keyed BLAKE3** is the MAC and content-addressing primitive where specified; “HMAC-BLAKE3” in old prose means keyed BLAKE3 with truncated output, not HMAC over BLAKE3.
- **ChaCha20 follows RFC 8439:** a 32-bit block counter and 96-bit nonce. The wire nonce includes a derived per-direction prefix and an 8-byte sequence value.
- **TPHT** is the primary succinct concurrent hash structure for caches and indices. Funnel Hashing is not a primary-path implementation.
- **Roaring sets and `IdSet64`** provide integer set algebra. `IdSet64` uses the canonical `R9IDSET\0` encoding and carries full-width UIDs, GIDs, serials, and certificate references; decoders accept only canonical bounded frames.
- **The FidTable is a sharded generational slab**, not a TPHT table that can evict authoritative state. Its wire handle remains eight bytes.
- **Unsafe boundaries are explicit.** TPHT growth and SIMD paths are audited exceptions; design documents claiming blanket `forbid(unsafe_code)` must be checked against each crate's actual attributes.

## Protocol and identity

- 9P2000.aead uses direction-, lane-, and generation-separated keys, two-stage Header/Payload authentication, exact-length bodies, and explicit feature negotiation.
- Resilience features are policy-gated. The presence of a codec or transport implementation does not make a feature default-on.
- Mesh identity, enrollment, Noise, grants, discovery, and RBAC each have one canonical production implementation. Legacy fixed-size certificate/Noise records and interim versioned records are not separate supported profiles; their encodings and selectors are rejected.
- RBAC policy mutation and identity revocation are different operations. Routine role/policy changes should not mint certificates or add serials to CRLs.
- RBAC policy is one signed unified image (`R9RBAC\0\0`) with membership, roles/scopes, explicit principals, projections, and quotas in fixed sections. Policy sequences are full-width `u64` values; narrow masks, numeric sentinels, and separate quota extensions are not accepted.

## Declarative systems and evidence

- Nix and the guest Rust `r9-nixcfg` evaluator must maintain option/default/validation parity. The option reference is generated, not an independent schema.
- `r9-rebuild` generations are staged and activated atomically, with recovery and rollback distinct from destructive factory reset.
- The unified minimega catalog uses a 13-node superset and stable experiment IDs. Older subsystem documents provide rationale but do not define competing registries.
- Native minimega compatibility means the pinned RON/gob protocol. Private r9-cc NDJSON/MMCC framing is not a substitute.
- Host, composed, QEMU, minimega-functional, benchmark, and physical evidence remain separate. Required legs cannot be silently skipped. Current implementation evidence must come from tests or gates run against the canonical artifacts; results from retired formats are historical and are not transferred.

## Superseded designs

The following belong in history rather than current guidance:

- software RAM encryption, shadow frames, and PKEY-based sibling isolation;
- `RFCKEY`, `RFROBASE`, and `RFRANDMEM`;
- TPHT-backed authoritative FidTable storage;
- Rust rewrites of Harvey's `6c`/`6a`/`6l` and classic APE;
- an `a.out`-only native Rust toolchain and mandatory ELF conversion;
- retired legacy and interim mesh identity, enrollment, Noise, discovery, RBAC, vault, and publication encodings and their compatibility selectors;
- the restricted read-only home-subtree export and fail-closed `rx`/`rexexec` retirement stubs as parity endpoints;
- the superseded early milestone plans under `.planning/milestones/superseded/`;
- symmetric team-write and other retired minimega scenario variants listed in `docs/minimega-experiments/EXPERIMENTS.md`.

See the [timeline](../history/timeline.md) for when these decisions changed and the [documentation source map](source-map.md) for where their records live.
