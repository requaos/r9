# Security architecture

> **Status:** Current implementation with explicit trust, custody, and verification boundaries; not a claim of whole-system assurance.
> **Verified against:** 2026-12-28 canonical source check.
> **Scope:** Threat model, authenticated transport, canonical credential and CRL checks, trust roots and key custody, `RFNOLEGACY` and cleartext containment, certified mount/export/CPU sessions, RBAC and quotas, migration identity, and the unsafe-code boundary. The older [threat-model draft](../threat-model.md) contains historical status; current code and the ledgers linked here take precedence.

## Threat model

### Assets and attackers

The primary assets are process memory, authenticated session secrets and channel keys, capability tokens, file and lease state, principal identity, long-lived static and signing seeds, domain authority and witness keys, revocation state, and the integrity of data crossing node boundaries. The main attacker classes are:

- an on-path adversary that reads, injects, replays, splices, drops, delays, or reorders packets;
- a malicious local process probing MMU, namespace, device, snapshot, or cleartext-channel boundaries;
- an authenticated principal attempting to exceed its capability, group, RBAC, or lease authority, or to continue after revocation or expiry;
- a cleartext 9P peer and anyone on its path;
- a stale, forged, or rolled-back credential, revocation list, directory, or RBAC policy;
- a malicious or unresponsive lease holder attempting to stall other clients;
- forged discovery, route, or migration sources attempting to move a peer, publish unauthorized service state, or restore a process without identity.

The memory boundary is hardware MMU isolation (`CR3`, `TTBR0`, or `satp`) with user/kernel separation and read-only executable mappings. It is not a software key-per-process boundary.

```mermaid
flowchart LR
    subgraph U[Untrusted inputs]
        NET[Network frames and route hints]
        PROC[User syscalls and device writes]
        CLEAR[Cleartext 9P peers]
        SNAP[Migration snapshots]
    end

    subgraph B[Enforcement boundaries]
        AEAD[Authenticated transport + replay checks]
        MMU[MMU + closed syscall surface]
        GATE[RFNOLEGACY + cleartext gateway]
        DECODE[Bounds-checked wire + identity/policy/CRL checks]
    end

    subgraph T[Trusted state]
        MEM[Process memory]
        KEYS[Factotum keys and channel keys]
        FILES[Files, capabilities, leases]
        ID[Principal, credentials, CRL, sessions]
    end

    NET --> AEAD --> KEYS
    NET --> AEAD --> FILES
    PROC --> MMU --> MEM
    CLEAR --> GATE --> FILES
    SNAP --> DECODE --> ID
    SNAP --> DECODE --> MEM
```

**Direction and status:** untrusted inputs cross left-to-right only after their respective checks. These are independent boundaries; a valid network session does not make a snapshot trustworthy, a valid principal does not make a cleartext channel safe, and a valid signature does not by itself authorize a service.

### Explicitly out of scope or not solved

- Physical DRAM bus probing, cold-boot attacks, and arbitrary code execution in kernel context.
- Software encryption of all pages at rest. Sealed pager and migration frames are specific mechanisms, not a general memory-encryption guarantee.
- Compromise of `factotum`, the domain authority, a witness signing key, or a replica holding cluster signing material. Factotum is the local key-custody boundary.
- All denial-of-service forms, timing/cache/speculative side channels, and traffic analysis. AEAD authenticates but does not hide control headers, message types, sizes, handles, or timing.
- Treating a performance target, host mock, or successful unit test as a hardware security proof.

## Authenticated transport and capability checks

The `9P2000.aead` implementation uses ChaCha20 payload protection and keyed BLAKE3 authentication. Control headers remain visible but are authenticated; replay windows, sequence validation, rekey handling, and fail-closed MAC checks protect against injection, splicing, and replay. Authenticated identity and capabilities are required for pooled connections and privileged operations.

The transport uses one canonical certified Noise profile: `Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3` with prologue `9P2000.aead/factotum`. Msg1 carries one canonical `R9CRED\0\0` credential in `144 + credential` bytes; Msg2 carries one canonical `R9GRANT\0` grant in `64 + grant` bytes. The grant binds the origin principal, full issuer-qualified leaf reference, serving domain, server epoch, effective group commitment, and a nonzero capability token. Factotum verifies the peer's chain, pinned root, fresh complete CRL, key possession, policy binding, and effective-group subset before returning the grant and exact peer credential (`ServerDone`). See [9P2000.aead protocol reference](../protocols/9p2000-aead.md).

Optional feature families exist in source for reliable BulkPage, multipath, RAS callbacks, page manifests, and fenced burst writes. The current default registry is deliberately conservative: [`port/src/features.rs`](../../port/src/features.rs) keeps `IMPLEMENTED_FEATURES = 0`, and default offer/requirement/server policies are zero. Do not assume an optional feature is enabled merely because its implementation and tests exist. The `06-23` certified policy explicitly offers `0x27` (`FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH`, adding bit 6 only with the journal-backed policy) and requires explicit `datagram_mesh`; Metadata/Control remain single-path and TCP multipath is forbidden. Host/model and recorded a64/x64 live venue evidence is in `06-24-EVIDENCE.md`; default boot behavior is unchanged.

## Trust, custody, and revocation

### Trust roots and publication

Every mesh domain has an independently pinned `RootPin` containing the domain, issuer ID, key ID, and Ed25519 public key. A presented certificate or key never replaces a pin. Authority rotation is accepted only through the authenticated pin-history and witnessed publication rules; publication streams use canonical `R9PAIR\0\0`, `R9LIST\0\0`, and `R9WIT\0\0\0` envelopes, and witness receipts are fixed-width `R9ACK\0\0\0` records signed by a witness key distinct from the CRL and pair signing keys. Missing, corrupt, or rolled-back publication state refuses service rather than resetting to empty.

Credentials are canonical `R9CRED\0\0` envelopes carrying 256-byte `R9MC` certificates and canonical `R9IDSET\0` group frames. Verification checks the independently pinned root, chain signatures, certificate validity, epoch floor, the complete leaf and parent `(domain, issuer_id, serial)` references, and named UID revocation. A fixed-size certificate carried inside a variable-size credential is still one identity namespace; the RBAC policy, membership view, CPU session, migration identity, beacon, and telemetry namespaces are separate.

Discovery beacons (`MeshBeacon` / `R9BEACON`) carry a complete leaf certificate reference, node ID, and signed service metadata. The beacon signing key is an issuer-signed Ed25519 key in the leaf certificate, not an unsigned field in the beacon. Verifiers require an independently trusted domain, root pin/history, fresh complete CRL, exact stored canonical credential matching the beacon's full reference and node ID, and separately resolved policy. Beacon authentication is not service authorization; service authorization happens only after canonical Noise and RBAC/grant evaluation.

### Fresh CRL and live revocation

Revocation uses the canonical complete `R9CRL\0\0\0` list: one domain-wide UID set and an issuer-ID-ordered directory of `(issuer_id, serial set)` entries. The signed header carries a monotonic `seq`, minimum valid-from epoch, and domain `current_epoch`; one epoch is one day. The epoch comes from the signed CRL and never from the wall clock. The wall clock only sanity-checks the trusted publication time: a list dated more than one epoch in the future or older than two epochs is stale.

There is one freshness rule in [`crypto/src/crl.rs`](../../crypto/src/crl.rs). A list with no verified CRL, a zero epoch, an epoch behind one already seen (rollback), a future publication time, or age over two epochs is stale. Stale or missing CRL state refuses new mesh sessions and new operations that require a fresh view. A live session watcher or supervisor re-reads the CRL: revocation of the leaf reference, its parent reference, or the named UID ends the session; the login supervisor drops the user's keys, posts `hangup`, waits a short grace period, and then kills remaining processes. For live-swap `Treclaim` batches, a fresh CRL gate checks the full source and destination leaf/parent references and the named UID before any mutation; a missing or stale CRL aborts the batch with zero changes. Under the D-26 contract (implemented by `06-22` with host/model evidence), ticketed `LIVE_SWAP` also requires fresh canonical CRL/publication checks in the `domstate` migration transaction and at the certified export; unticketed, stale, revoked, or wrong-identity batches remain rejected before any effect.

### Key custody and the Factotum vault

Factotum keeps long-lived keys local. The canonical vault is `R9VAULT\0` with a 53-byte header, Argon2id (KDF id 1, default 19 MiB / 2 passes / 1 lane, bounded open limits), HKDF-SHA256 labels `r9 vault\0`, `r9 vault encryption\0`, and `r9 vault authentication\0`, ChaCha20 encryption, and a 32-byte encrypt-then-MAC keyed-BLAKE3 tag over all preceding bytes. The plaintext cap is 65,536 bytes. The protected `key proto=mesh_id` line holds public attributes (`dom`, `uid`, `issuer`, `serial`, `cred` digest) and local `!priv` (X25519 static seed) and `!sign` (Ed25519 beacon seed). The companion file is named by the lowercase hex BLAKE3 digest of the exact canonical `R9CRED\0\0` bytes; unlock verifies the digest, chain, pinned root, fresh CRL, epoch, principal/leaf reference, and signed user directory before replacing the resident identity. Publishing writes the companion to a temporary mode-0400 file, verifies it, seals the vault to a mode-0600 temporary file, and renames the vault last so cancellation or mismatch leaves the existing identity intact.

Seeds and passphrases never enter Nix expressions, process arguments, logs, public companions, enrollment files, or RPC replies; secret buffers are zeroized. Old vault bytes, old protected payloads, and mismatched companions are rejected without conversion.

Desktop enrolled profiles keep a local `client.key` (raw 32-byte X25519 secret, mode `0600`), an `enrollment` text file with canonical fields, and digest-named binary credential companions in private mode-`0700` directories; writes are atomic and reconnects do not rotate the key. Android seals the local private key with a non-exportable Android Keystore AES-256-GCM key bound to the domain and stores canonical credentials in app-private files named by digest. Neither client places private keys in QR codes, URIs, command lines, or debug output.

## Certified sessions, RBAC, and quotas

Canonical Noise plus Factotum produces the authenticated grant and credential used by certified mount, export, and CPU/import sessions. Server admission requires an explicitly configured protected profile, independently trusted root pin and witness receipt, fresh complete CRL, checked credential chain, matching Noise peer key, policy domain, server epoch, and service membership. The CPU service requires the `cpu_access` group; `import` requires the `import` group and an exact configured export root under `/mnt/export`. There is no anonymous or empty-certificate downgrade.

The canonical policy and export path uses the unified `R9RBAC\0\0` image with full-width principals, UIDs, GIDs, `SetRef` group sets, roles, scopes, and quotas. A policy change advances the full-width sequence without reconnecting the transport; open handles are re-evaluated on their next protected operation, deferred operations are cancelled, and debt remains keyed to the verified full-width owner rather than a quota ID. Certified `#m/ctl export`/`mount` sessions bind the grant, both certificate references, the effective group frame, unified policy handle, and quota table before accepting any FID; each protected transaction rechecks the witnessed receipt/publication and fresh CRL so revocation closes the session.

**Dated owner direction (2026-12-28).** The owner approved full mount/export and remote-execution parity on 2026-12-28: explicit arbitrary writable export roots, persistent multi-client export listening, writable FID/stream/lease continuity across rebind, and canonical protected-profile `rx`/`rexexec`. This direction was recorded after the earlier legacy deletion and execution record; it is a later dated owner decision, not retroactive authorization for that deletion and does not rewrite that history.

### Frozen durable quota, idempotent mutation, and mobility contract (2026-12-31, `06-16`)

**Implementation and evidence status (2026-12-31 / 2027-01-01):** the durable quota, operation-ID journal/reconciliation, whole-compound admission, ticketed certified `LIVE_SWAP`, and certified multipath mechanisms below are implemented by follow-up `06-17`..`06-23`; host/model evidence is recorded in the plan summaries and `06-24-EVIDENCE.md`. Recorded QEMU venues (a64/x64 where listed) cover the durability, domstate, quota, multipath and stream gates; the integrated three-replica/two-serving-node live driver and live certified migration through `migd` are skipped/not claimed, and physical/minimega venues remain unclaimed. Normative layouts and vectors are in the [9P2000.aead protocol reference](../protocols/9p2000-aead.md), the [domstate contract](../mesh/domstate.md), the quota/RBAC and service-discovery contracts, the migration contract, and the golden contract vectors.

- **`domstate` replicated domain authority.** A native replicated domain-state service `domstate` owns each domain's quota meters, allowance leases, detached sessions, operation-journal backups, and migration tickets. Each domain uses one Raft-style consensus group with an authority-signed static three-member configuration and quorum two, durable term/vote/log/snapshot state, durable append before `AppendEntries` acknowledgement, deterministic in-order application, and a mandatory current-term no-op committed before a new leader serves. Membership is static: no dynamic membership, learners, joint consensus, endpoint rewrite, Byzantine-fault claim, automatic restart of a wiped or corrupt replica as an empty voter, or treating FROST operator signing as consensus. Discovery supplies endpoints only and never establishes membership or quorum. Service authorization uses canonical Noise, node credentials, fresh CRLs, and `WRITE` on the exact `svc://domstate/<32-lowercase-domain-hex>/<32-lowercase-cluster-hex>` scope.
- **Domain allowance and local spending.** A principal's allowance is one aggregate domain allowance across all serving nodes, delegated as time-bounded `Allowance lease`s that nodes spend locally without a per-charge service call. There is one outstanding lease per owner per serving node; acquisition, renewal, and return retries return the stored result. FID grants are headroom: opening a FID moves one slot into the domain open-FID count, where it remains through lease expiry and detach, while only unused headroom returns or expires. Each serving authority has one shared local allowance view and `set_rbac_policy` never creates a private table. Meter snapshots and crash-liability checkpoints bound crash loss; recovery charges the whole bounded checkpoint window so stale local state cannot respend credit. A spent or expired lease refuses new data operations until quorum-backed renewal; control operations stay exempt, there is no local fallback, and a node without quorum fails closed.
- **Operation IDs and durable mutation.** Every AEAD mutation carries advisory extension bit 11 `EXT_OPERATION_ID` with negotiated feature bit 6 `FEAT_OPERATION_ID` (a recognized operation ID without the feature, a missing required ID, or an old peer that would skip it fails before any effect). Operation scope is `(export_id, logical_session_id, operation_id)` with stable session identity/version and a 32-byte canonical request fingerprint; a mismatched fingerprint returns `operation id conflict` with no effect. The durable operation journal records intents before backend effect and semantic replies after effect with two ordered barriers, joins live duplicates in one single-flight execution, returns the stored semantic reply under current tag and keys (never old sealed bytes, tokens, or nonces), and bounds storage at 4,096 records / 64 MiB / 16 MiB per reply with no silent eviction or TTL retirement of unresolved intents. Recovery uses authoritative backend reconciliation `reconcile(intent) -> NotApplied | Applied(semantic_reply) | RetryLater`: `Applied` includes terminal errors, short/partial outcomes, and session effects; `NotApplied` permits fresh authority/quota validation and one apply under the same ID; `RetryLater` keeps the session/export fenced. A backend that cannot reconcile refuses AEAD mutations; content comparison and blind replay are not proof.
- **Whole-compound admission and congestion.** A compound is planned and admitted as a whole script before `clunk_current` or any backend/FID/lease/stream/rename/metadata effect. Quota refusal returns `Rcompound.status = 122` (`COMPOUND_EQUOTA`/`EDQUOT`) with `num_completed=0`, an empty result stream, and zero effects; existing non-quota prefix results and status mappings remain unchanged. Congestion scales derive from the serving node's own link telemetry and enforce all four QoS classes, elastic borrow, and heavy-congestion deferral/refusal of anonymous bulk within the existing one-second deadlock-free bound, while Control is never shaped into deadlock.
- **Certified ticketed `LIVE_SWAP`.** Certified exports accept a magic-tagged `LIVE_SWAP` batch only inside a current `domstate` migration transaction with full authenticated caller context, fresh canonical CRL/publication checks, matching source/destination/session identity, the expected operation-journal high-water mark, and a migration ticket. Only destination `migd`, authenticated as the same full user principal with fresh node credentials, current CRL/publication, and `WRITE` on the exact `domstate` service scope, may initiate `MigrationPrepare`; `MigrationPrepare` quorum-commits before source proof minting, and `MigrationCommit` atomically transfers ownership and used-FID accounting, fences the old source first, and rotates selector/handle generation without changing lease generations or revoking unrelated leases. Unticketed, stale, wrong-node, wrong-principal, revoked, active, or ambiguous batches remain rejected; plain detached-session rebind is not `LIVE_SWAP`; the raw capability token never reaches the service or destination userland, and replicated service records carry only public IDs, digests, counters and statuses, never secrets or raw capability tokens. The service uses a static signed three-voter membership; no runtime membership mutation or wiped-replica empty-voter rejoin is accepted. Host/model tests do not prove live migration; the live certified migration venue is not run and is not claimed.
- **Certified BulkPage multipath.** The certified offer is `FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH` (`0x27`), adding `FEAT_OPERATION_ID` (`0x40`) only when the operation journal is genuinely available. `FEAT_MULTIPATH` applies only to independent `BulkPage` work over authenticated `datagram_mesh` routes, with healthy round-robin, persistent stream affinity, and failover preserving identical sealed inner bytes under a fresh outer shim. Metadata and Control remain single-path; TCP multipath and multiple outstanding frames per stream are forbidden.
- **No legacy or fallback seam.** The contract preserves canonical Noise, identity, credential, CRL, grant, and unified RBAC rules and introduces no legacy authentication, capability, mount, reclaim, decoder, local quota fallback, or plain legacy 9P2000 replay claim. Unticketed certified `LIVE_SWAP` remains rejected.

### Export root confinement, custody, and FID state

`#m/ctl export` requires an explicit absolute `root=<absolute-path>` (including the explicit whole-root case `root=/`), with optional `mode=ro|rw` defaulting to `ro` and `telemetry=none|mesh` defaulting to `none`. Missing, duplicate, misplaced, unknown, versioned, or extra operands are rejected before announce or listener side effects. Root text is never authority by itself: `certified::control` validates syntax and configuration under `iseve`, captures an immutable `NamespaceBlueprint` describing the caller-visible mount topology and each mount's reattachment provenance, then dispatches a mapped-user worker. The blueprint never contains or copies a backend `Mnt`, `FID`, or `Chan` and is never built with `Pgrp::deep_copy`.

The mapped-user worker enters mapped-user custody before any namespace attachment. It creates fresh `slash`, `dot`, and `Pgrp` objects and replays each blueprint mount in order by freshly binding reproducible local binds or device attaches. Unproven hostowner-only or `DEV_MNT` mounts without canonical reauthentication are rejected rather than reused. It resolves the export root through namespace-aware `namec(..., Open)` in the reconstructed namespace, requires a directory and a mapped-user open check, and retains the reconstructed namespace and root for the export lifetime. Later live binds or unmounts do not expand or redirect an existing export. A root that is itself a mount point keeps the namespace-aware mount chain rather than bypassing nested mounts or unions.

For every client operation the kernel export uses a FID-aware namespace VFS (`ChanVfs`): per-export-FID backend `Chan`, open mode, format, offset, ORCLOSE, and lease state, with namespace-aware union/mount walk, create, remove, stat, wstat, sync, volatility, and stream operations. Mutable open/walk state is keyed by export FID, never by QID: same-QID FIDs retain independent modes, formats, offsets, and leases. Backend object identity is `(dev, devno, qid.path)`; `qid.vers` is an object version and is excluded from stable lease and object identity. Root removal or rename, writes to the root as a regular file, path escapes, and malformed stat records fail before mutation.

`iseve` authorizes syntax and control configuration only. All export root, mount, and backend attachment and all client operations execute under the configured mapped-user authority with normal kernel filesystem DAC and ownership checks; `iseve` is never an ambient read or write bypass for exported data. Changing a file's owner or mode does not change the authenticated principal or quota owner.

`telemetry` is an explicit optional read-only projection, not part of the mutable backend. `telemetry=none` inserts no artificial nodes and never shadows a real `/net/mesh`. `telemetry=mesh` installs a separately policy-gated `MeshNamespaceVfs` decorator with reserved synthetic QIDs, the exporter's verified caller/owner and stats registration, and only walk/open/read/stat/clunk behavior. Create, write, remove, wstat, truncate, and sync attempts against synthetic or reserved mesh paths are refused without touching backend storage, and no synthetic `#m/ctl` exists.

The persistent listener caps active connections at 32 with backpressure. Every connection has its own Factotum RPC, credential binding, `ExportSession`, sealed transport, and FID/VFS state; only publication/policy, quota, lease-domain, listener registry, and bounded coordination metadata are shared. The bounded listener-wide `NamespaceIndex` maps `(connection_id, fid)` to export-relative path, scope, backend object, lease, and open metadata (32,768 entries maximum); `RenameGate` admits ordinary operations on its shared side and rename or successor metadata installation on its exclusive side with a bounded wait. A backend rename whose metadata installation fails is fatal, never an ordinary success.

Quota meters are one bounded process-wide registry keyed by serving authority `(domain[16], issuer_id[16])`: every export and connection under the same authority shares one `PrincipalMeterTable`, and every owner key retains complete origin identity. Different authorities never share a table, and a table is never reset on reconnect or rebind. Lease conflict and fencing use one deliberately retained `LeaseHub` per lease domain `(domain[16], issuer_id[16])` rather than a fresh hub per call; lease object identity is `LeaseObjectId { dev, devno, qid_path }`, excluding `qid.vers`. The shared table preserves anonymous fairness and aggregate debt under the canonical quota lattice. The 2026-12-31 follow-up `06-20` replaces this process-local table as the cross-node domain quota authority with the replicated `domstate` service and local allowance leases; the `PrincipalMeterTable` remains the local GCRA/FID enforcement table inside the shared `DomainQuotaClient` view. Host/model tests and the recorded live six-guest aarch64/x86_64 quota gates cover aggregate allowances, FID headroom, crash liability, anonymous children, congestion, and outage/expiry refusal; kernel `#I` listener wiring and the integrated live driver remain host/build-tested or skipped as recorded.

A changed publication receipt is validated by listener-wide `PublicationState` before any install: witness signature, `check_successor(previous)`, bounded directory/policy/CRL verification, unified policy decode, and an unchanged-receipt recheck after loading. The listener then enters a `Reloading` admission gate, stops admitting new operations, and drains already-admitted operations; their completion is the revocation linearization point. It recomputes every surviving FID's effective permissions and open-handle demotion under the staged policy, cancels deferred work, prepares a policy-driven write-to-read lease downgrade (`request_downgrade_object`, 5 s acknowledgement bound; timeout fences only the silent writer), atomically installs checkpoint, CRL, policy contents, and surviving generations, closes affected sessions, and releases the gate. Sessions whose credential, origin or mapped principal, user, membership, leaf or parent reference, or effective-group bytes changed are closed; a policy that would widen an existing grant also closes rather than broadening it. CRL-only and quota-only successors preserve lease generations, debt, and unaffected sessions. Missing, stale, rollback, mixed, or invalid successor state is fatal and closes everything rather than continuing with old authority.

### Detached sessions and rebind

Certified export rebind uses the advisory 32-byte `EXT_RESUME_SELECTOR` extension (bit 10). The server generates an opaque nonzero selector distinct from the capability token, emits it on authenticated `Rattach`, and accepts it only in a fresh canonical authenticated rebind `Tattach`; it is rotated on every adoption and is single-use. Validation requires the same export and fresh binding identity (origin, mapped user, effective-set digest, leaf and parent references, peer, and non-rollback epoch/sequence); active, ambiguous, wrong-export, wrong-identity, wrong-leaf/parent/peer, expired, or raw-old-token selectors fail before any VFS or stream effect. The detached registry is bounded to 32 entries with a 300,000 ms monotonic retention window; expiry clunks FIDs and releases quota, lease, telemetry, and VFS resources. A valid adoption preserves the same `ExportSession`, VFS, open writable FIDs, streams, leases, and quota debt while the old transport is fenced and closed before new writes or streams. The earlier blanket rejection of `TRECLAIM(LIVE_SWAP)` on certified export sessions is superseded for the ticketed `domstate` migration transaction only (`06-16`, D-26; implemented by `06-22` with host/model evidence): a batch is accepted only with a current `EXT_MIGRATION_TICKET` bound to the full caller context, session/version, request fingerprint, journal high-water mark, and resources; old-source fencing and unchanged lease generations with zero unrelated revokes are required; unticketed, stale, wrong-node, wrong-principal, revoked, active, ambiguous, or session-mismatched batches remain rejected, and plain detached-session rebind is not `LIVE_SWAP`. Detached sessions are retained 300,000 ms / 32 entries per listener and their durable state is owned by the replicating `domstate` session records; live certified migration remains unclaimed.

CPU and import sessions are certified through `cpusrv serve`/`session` under a dedicated non-hostowner service account and isolated namespace. Admission checks the protected profile, witness receipt, fresh complete CRL, canonical credential chain, server epoch, and configured service membership: `cpu_access` for CPU sessions and `import` for imports, where the attach name must resolve to the exact configured export tree. The registry rechecks bindings and publication on updates and clock ticks, dispatches effects only after a fresh check, and hangs up on revocation. `cpusrv` does not itself run the quota meter; quota enforcement is part of the canonical `port::exportfs` certified session path.

`rx` and `rexexec` are canonical protected-profile services on TCP 17009, with per-call `rexexec` on fds 0/1 under the existing `listen` mechanism. `rexexec` uses the canonical raw exchange with service and aname `rexec` (`Service::Rexec`), one fixed configured mapped account per listener, and required `cpu_access` group membership; `import` alone never authorizes shell execution. `rx -l` only asserts a claimed name, which must equal the resolved directory login and the configured account; no flag selects another account, `capuse` is never called, and Factotum is never remounted from a peer claim. Before namespace creation or spawn, admission requires the configured account, current process user, mapped `User(dom,uid)`, resolved witnessed `R9US` directory user, leaf/parent/effective-group binding under the unified RBAC policy, and fresh witnessed publication to agree. The sealed application protocol keeps the six record kinds CMD, STDIN, STDIN_EOF, STDOUT, STDERR, and EXIT with an individual record body at most 65,536 bytes, one valid UTF-8 CMD per connection, separated stdout/stderr, exact four-byte exit status, and no automatic reconnect or replay. The server performs `newns(mapped_user)` and applies `RFNOLEGACY` before running `/bin/rc -lc` with per-call child ownership and targeted hangup. Per-packet and idle witnessed-publication/CRL/policy guards recompute the unified admission binding; revocation closes the transport and kills the exact child, suppressing further output and EXIT. The `listen` supervisor caps active children at 32 with reaping and backpressure, enforces a per-call handshake watchdog, and redirects process fd 2 to a restricted append-only log or sink before diagnostics or authentication so server and `newns` diagnostics never reach the sealed stream; child stderr is carried only as STDERR records. The `rx` CLI has no independent trusted publication inputs and therefore claims no independent client CRL guard: revocation completion relies on the server's mandatory guard closing the sealed channel (plus any guard actually returned by the protected-profile handoff), not on client-side CRL verification. No anonymous, node-only, empty-credential, legacy trust-selector, or fallback path exists, and no command-process quota is fabricated from FID, byte-I/O, or stream meters.

Certified sessions bind a verified login to a fresh 128-bit session ID (SID). `factotum login` receives protected profile material over a private pipe; `#c/principal` is read-only and identity propagates across fork and exec. A name or SID alone grants nothing: the signed leaf/parent references, UID, policy domain, membership, and current revocation state determine authority. Administrative revocation selects either the full `(domain, uid)` or the `(domain, issuer_id, serial)` certificate reference, and matching includes the leaf and its parent reference.

### General-purpose migration identity

Every canonical process migration snapshot is `R9PSNAP\0` with a mandatory trailing canonical `R9LOGIN\0` block. `/proc/<pid>/snap` capture fails closed with `EANONYMOUS` when the process has no verified principal, and restore rejects missing, zero, old-format, anonymous, closed-SID, revoked, or mismatched login blocks. `principal::bind_migrated` validates the login, requires an open SID, rejoins a matching active session, refuses a closed/revoked/mismatched one, and never transfers a display reservation. The general `migd` target path uses this structural binding; a `check_target` helper exists for checking a snapshot login against a current witnessed publication and `cpu_access` membership, but general `migd --serve` does not call it. The certified ARM64 handoff additionally verifies the job image digest, current policy, live login, and a one-use Factotum destination grant that is burned on every attempt.

The general-purpose `migd --serve` / `--migrate` implementation supports frozen containers and full process state, but it is a different path with classic `9P2000` transport over TCP, plaintext page writes, and different evidence. It must not inherit the certified handoff's confidentiality or admission claims. See [live process migration](live-process-migration.md) and the [certified handoff record](../../.planning/desktop-milestone/IS5-HANDOFF.md).

Operator commands are in [certified sessions](../certified-sessions.md):

```text
session list
session attach -w SID
session attach -f SID
session detach
session logout
```

## `RFNOLEGACY` and cleartext containment

`RFNOLEGACY` is `rfork` bit 18. A channel marked `untrusted_wire` is refused to a flagged process across name resolution, open/create, bind/mount, and inheritance paths. `legacy_mount_fd` treats an already marked channel, a `#D` SSL session, or a `#I` network conversation as cleartext unless the mount completes the sealed protocol. A local `#|` pipe is not itself a cleartext wire.

The cleartext gateway accepts `9P2000`, `9P2000.u`, `9P2000.e`, and `9P2000.L`. Each `LegacySession` owns ingress and egress bounce frames. Frames are decoded and encoded there, then the whole frame is zeroized and the architecture cache-clean hook runs. The kernel heap is non-pageable in this implementation; the gateway does not claim that cleartext never exists anywhere else.

```mermaid
sequenceDiagram
    autonumber
    participant P as Cleartext 9P peer
    participant G as LegacySession gateway
    participant C as Chan / namec
    participant U as User process

    P->>G: 9P2000 / .u / .e / .L frame
    G->>G: Copy into ingress bounce, validate and dispatch
    G->>G: Encode reply in egress bounce
    G-->>P: Reply bytes
    G->>G: Zeroize both frames + cache clean hook
    G->>C: Mark resulting chan untrusted_wire
    alt Process has RFNOLEGACY
        U->>C: walk / open / create / bind / mount / inherit
        C-->>U: Eperm: permission denied: RFNOLEGACY
    else Process has no RFNOLEGACY and operation is permitted
        U->>C: Use cleartext channel
    end
```

**Boundary caveats:**

- `RFNOLEGACY` is containment, not encryption. Cleartext on the channel is visible and modifiable by its peer and on-path attackers.
- A userspace process that pumps cleartext network data into a local pipe can hide that fact from the kernel's channel marker. The kernel cannot police semantics it cannot observe.
- Migration restore latches `RFNOLEGACY` before namespace and descriptor replay, so a snapshot cannot silently attach an untrusted channel to a flagged target.
- `private` marks a process non-migratable and sets both privacy and noswap wire bits. The standalone `noswap` ctl verb is a compatibility no-op.

Sources: [`port/src/legacy_9p.rs`](../../port/src/legacy_9p.rs), [`port/src/namec.rs`](../../port/src/namec.rs), [`port/src/rfork.rs`](../../port/src/rfork.rs), and [`port/src/devproc.rs`](../../port/src/devproc.rs).

## Unsafe-code boundary

The project does **not** have a single blanket “all Rust is unsafe-free” boundary. Its actual rule is narrower and auditable:

| Area | Current rule |
|---|---|
| `crypto/` | Crate-wide `#![forbid(unsafe_code)]`. |
| `drivers/` | Crate-wide `#![forbid(unsafe_code)]`; dependency direction is `arch -> drivers -> port`. |
| Most portable `port/` modules | Module-level `#![forbid(unsafe_code)]`, including migration wire codecs, `devproc`, `devaudio`, `devvm`, and the cleartext gateway. |
| Named `port/` exceptions | `globalalloc`, `mcslock`, `framestore`, and `devip_waker` contain production unsafe sites; `port/src/lib.rs` documents them. |
| `ds/` | Unsafe is confined to named TPHT pointer and SIMD modules; many other modules explicitly forbid it. |
| Architecture crates | Privileged instructions, raw page-table access, context switching, MMIO, and selected SIMD operations use audited unsafe blocks behind safe interfaces. |
| Userspace | Not universally unsafe-free. For example, architecture-specific NEON/RVV inference kernels use documented unsafe operations while `migd`, `migctl`, `migwork`, `netmgr`, `audiomux`, and `r9-waybridge` forbid unsafe code. |

[`UNSAFE-AUDIT.md`](../../UNSAFE-AUDIT.md) is the site-by-site ledger. The general-purpose migration delta records 21 new aarch64 blocks and six new x86_64 blocks, while the portable migration crates add none. Every unsafe block requires a local safety invariant; a safe trait or codec does not prove the implementation below it is correct.

Wire parsers prefer explicit little-endian byte codecs, checked lengths, canonical zero padding, and count ceilings over packed native structs. This avoids alignment traps and makes hostile snapshot/network input a validation problem rather than a raw-pointer cast.

## Evidence and remaining assurance work

This page was checked against the canonical full-parity source and the follow-up `06-17`..`06-23` implementation records. Host tests passed for the canonical export/multi-client/rebind/successor and rexec paths and the related port, cpusrv, meshsession, and nettools suites. The 2026-12-31 durable quota, operation-ID journal/reconciliation, whole-compound status 122, ticketed `LIVE_SWAP`, and BulkPage multipath mechanisms are implemented; host/model evidence is recorded in `06-24-EVIDENCE.md`, and recorded QEMU a64/x64 gates cover the listed durability, domstate, quota, multipath and stream paths. Physical, minimega, live certified migration, and the integrated three-replica/two-serving-node live venue remain unclaimed/skipped. No independent client CRL guard is claimed for `rx`; revocation closure in that client is provided by the server's mandatory per-packet/idle guard closing the sealed channel, not by a fabricated client publication check.

| Protection | Implementation | Host evidence boundary | QEMU / minimega / physical boundary | Remaining work |
|---|---|---|---|---|
| MMU process isolation | Architecture page tables and W^X user mappings | Kernel and migration restore tests passed in the canonical worktree | No physical-adversary claim | Booted negative tests and continuous architecture coverage |
| AEAD transport and canonical Noise | Sealed sessions, replay checks, canonical credential/grant checks, rekey | Protocol, packet, RBAC, identity, and transport suites passed | Recorded aarch64 HVF sealed-session runs; x86_64 and physical pending | Full feature/venue matrix, fleet and physical evidence |
| Trust roots, CRL, and revocation | Independent root pins, witnessed publication, fresh canonical CRL, live watchers, supervisor hangup/kill | CRL, freshness, witness, publication, supervision, reclaim, and admission suites passed | No x86_64 QEMU, minimega, or physical steady-state claim | Fleet propagation, physical clock/power scenarios |
| Key custody | Factotum vault and protected `mesh_id` profiles; digest-bound companions; desktop/Android local key storage | Vault, profile, enrollment, desktop, and FFI suites passed | No physical Android or hardware-backed keystore run recorded | Device provisioning and operational custody review |
| Cleartext containment | Bounce scrub/cache hook, untrusted markers, `RFNOLEGACY` refusals | Cleartext gateway and namec tests passed | No universal userspace-proxy containment claim | Live cleartext interop and migration restore adversarial cases |
| Certified sessions, RBAC, and quotas | Implemented and host-tested: signed identity, SID lifecycle, full-width policy/quota binding, one-use migration grants, root/NamespaceBlueprint confinement, FID-aware VFS, shared quota/lease state, Reloading successor linearization, detached resume selector, canonical rexec admission/process bounds; follow-up `06-17`..`06-23` adds replicated `domstate` static three-voter service, allowance leases/FID headroom/crash liability/anonymous children/congestion, operation-ID journal/reconciliation, whole-compound status 122, ticketed `LIVE_SWAP` (`EXT_MIGRATION_TICKET`, old-source fencing, no unrelated revokes), and certified BulkPage multipath with Metadata/Control single-path | Full-parity export, multi-client successor/quota/lease/rebind, telemetry isolation, rexec transport/admission/record/process host suites passed; host/model `durability_barrier`, `domstate`, `quota_live`, `operation_journal`, `compound_quota`, `certified_live_swap`, `certified_multipath`, `domstate_integration` and `multinode` suites passed twice with recorded counts in `06-24-EVIDENCE.md` | Recorded aarch64 HVF and x86_64 KVM gates cover durability/domstate/quota/multipath/stream as recorded; integrated three-replica/two-serving-node live driver and live certified migration skipped/not claimed; minimega and physical venues unrun | Preserve separation from classic migration and physical claims; expand only with new venue evidence; reconcile remaining static/venue gaps at owner review |
| Unsafe boundary | Module forbids plus audited exceptions | Lint/audit and unit tests passed | No proof of absence of memory-safety bugs | Keep audit synchronized with every new unsafe site |

Unverified venues for this page remain explicit: x86_64 QEMU canonical mesh/CPU/export/rexec scenarios, native minimega clusters, physical Raspberry Pi/desktop/mobile boards, and any venue without a dated run record. The correct assurance statement is scoped: r9 has substantial safe-Rust boundaries and host-tested security mechanisms (including the canonical full-parity export, multi-client successor/lease/quota/rebind, and rexec paths), with selected recorded aarch64 QEMU evidence. It does not yet have comprehensive x86_64, physical, fleet, or whole-system security verification, and no independent client CRL guard is claimed for `rx`.
