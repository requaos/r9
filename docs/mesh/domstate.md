# Domain-state service (`domstate`) contract

> **Status:** Normative contract frozen 2026-12-31, revision 1; implemented by follow-up `06-18`..`06-23` with host/model and recorded QEMU venue boundaries in `06-24-EVIDENCE.md`. Live certified `LIVE_SWAP` through `migd` has no recorded live pass and remains open.
> **Frozen:** 2026-12-31, revision 1.
> **Scope:** Static three-member replicated domain-state service for durable allowances, detached sessions, operation-journal backups, and certified migration handoffs. Golden bytes are in [contract vectors](../protocols/fixtures/d17-d31-contract-v1.json). Related contracts: [RBAC and quotas](rbac-and-quotas.md), [9P2000.aead protocol](../protocols/9p2000-aead.md), [live process migration](../architecture/live-process-migration.md), [security architecture](../architecture/security.md), [service discovery](../r9-mesh-service-discovery.md), and [identity and credential formats](identity-and-credential-formats.md).

All integers are unsigned little-endian. There is no implicit alignment, padding, trailing data, alternate decoder, or legacy fallback; reserved bytes are zero. IDs and digests are binary on the wire and lowercase hex only at text boundaries. `NodeId`, `Domain`, `IssuerId`, `ClusterId`, `ExportId`, `LogicalSessionId`, `OperationId`, `LeaseId`, `ServiceRequestId`, and `MigrationId` are 16 bytes; zero is invalid except where a field explicitly denotes absence. `OperationId` and every client or service request ID are cryptographically random, nonzero, and unique under their scope; no counter derived from a TCP connection or RPC tag is accepted.

The service is a crash-fault replicated group per `(domain, cluster_id)`; it is not Byzantine consensus, and no FROST operator-signing ceremony is treated as consensus. Every record decoder validates exact magic, exact field lengths, reserved zeros, nonzero identifiers, bounds, hash chains, and trailing digests before allocating state or mutating anything.

## 1. Service identity, RBAC, and discovery

The canonical RBAC scope is `svc://domstate/<32-lowercase-domain-hex>/<32-lowercase-cluster-hex>`. `READ` covers status and leader lookup. `WRITE` covers allowance, meter, detached-session, journal-backup, and migration commands. `DELEGATE` is reserved for offline administrative provisioning and offline replacement and never grants runtime membership mutation.

Discovery advertises the service with `res_class="domstate"` and `res_instance` equal to the first 16 lowercase hex characters of `cluster_id`. Discovery supplies endpoints only; it neither establishes membership nor supplies quorum. Membership comes solely from the signed `R9DSMBR\0` record, and the served endpoints are the initial endpoints in that record. Persist membership and last-known endpoints locally so a discovery outage cannot prevent quorum; Raft health is independent of the 30/330-second beacon lifecycle and never follows beacon health transitions.

Clients authenticate with canonical Noise, node credentials, fresh canonical CRLs, current publication, and the exact `svc://domstate/...` scope. All service commands carry a nonzero `ServiceRequestId` and are deduplicated at the state-machine boundary. Retain 65,536 request replies and 64 MiB of reply bytes per `(NodeId, node_incarnation)` in snapshots; exhaustion refuses new commands before effect and never silently evicts a reply. A clean restart returns outstanding leases before changing `node_incarnation`.

## 2. Static membership, bootstrap, and offline replacement

`R9DSMBR\0` is a fixed 276-byte signed membership record for this revision.

| Bytes | Width | Field | Rule |
|---:|---:|---|---|
| `0..8` | 8 | `magic` | Exact `R9DSMBR\0` |
| `8..10` | 2 | `signer_kid` | `u16` LE, nonzero; must equal pinned `kid` |
| `10..12` | 2 | `reserved` | Zero |
| `12..20` | 8 | `membership_seq` | `u64` LE, nonzero; higher sequences only through offline replacement |
| `20..36` | 16 | `domain` | Serving domain hash; must equal pinned `domain` |
| `36..52` | 16 | `cluster_id` | Nonzero cluster ID |
| `52..68` | 16 | `issuer_id` | Nonzero issuer ID; must equal pinned `issuer_id` |
| `68..70` | 2 | `voter_count` | Exact value 3 |
| `70..72` | 2 | `reserved2` | Zero |
| `72..120` | 48 | `voter_node_ids[3]` | Exactly three nonzero `NodeId`s, strictly ascending byte-lexicographic, unique; quorum 2 |
| `120..180` | 60 | `initial_endpoints[3]` | One 20-byte endpoint per voter: `addr_family[1]` (4 or 6), `zero[1]`, `port:u16` LE nonzero, `net_addr[16]` native IPv6 or IPv4-mapped IPv6 |
| `180..212` | 32 | `config_digest` | `config_digest = BLAKE3("r9 domstate config\0" \|\| canonical_tbs)` |
| `212..276` | 64 | `ed25519_sig` | Strict Ed25519 over `"r9 domstate membership\0" \|\| canonical_tbs` under pinned `(domain, issuer_id, kid)` |

`canonical_tbs` is `raw[0..180]`. The formula is config_digest = BLAKE3("r9 domstate config\0" || canonical_tbs), and the trailing signature is strict Ed25519 over `"r9 domstate membership\0" || canonical_tbs`. The complete signed input is `"r9 domstate membership\0" || canonical_tbs`; it must fit the canonical crypto backend's 4,096-byte checked bound, and this revision's record is exactly 276 bytes (`config_digest` and signature are not inside `canonical_tbs`). The golden vector is `membership` in the [contract vectors](../protocols/fixtures/d17-d31-contract-v1.json): `canonical_tbs_hex`, `config_digest_hex` (`40703833115b6e4d672952452064e8e60ef2c8e8b6d8353d58fdf1e01cfd6dc8`), `public_key_hex`, `signature_hex`, and `record_hex`.

Static status is explicit: no dynamic membership, no AddServer/RemoveServer/ChangeMembership commands, no joint consensus, no learner promotion, no runtime endpoint rewrite, and no automatic wiped-replica restart. A running service never applies membership changes from the network or service API.

- **Initial creation:** requires an explicit signed bootstrap permit under the same pinned `(domain, issuer_id, kid)` naming `domain`, `cluster_id`, `config_digest`, and the exact three voters; ordinary open never initializes an empty voter set.
- **Offline replacement:** stop all voters, install a higher-sequence authority-signed three-voter record plus an authenticated snapshot and log copy on each surviving/restored voter, then restart the static set. A revoked or destroyed replica is replaced only by this procedure; a wiped/corrupt replica never rejoins as an empty voter and replacement requires a snapshot.

Corruption cases for `R9DSMBR\0`: bad magic, any length other than 276, trailing byte, zero `signer_kid` or `membership_seq`, reserved bytes nonzero, `voter_count != 3`, unsorted or duplicate voters, zero voter ID, bad endpoint family, zero endpoint port, mismatched domain/cluster/issuer pin, recomputed-digest mismatch, wrong signer/KID, bad signature, or signed input over 4,096 bytes are rejected with no state change.

## 3. Raft hard state, log, and snapshot records

### 3.1 `R9DSHARD\0` — hard state (186 bytes)

| Bytes | Width | Field | Rule |
|---:|---:|---|---|
| `0..9` | 9 | `magic` | Exact `R9DSHARD\0` |
| `9..17` | 8 | `current_term` | `u64` LE, nonzero |
| `17` | 1 | `voted_for_present` | 0 or 1 |
| `18..34` | 16 | `voted_for` | Zero iff absent, nonzero `NodeId` iff present |
| `34..66` | 32 | `config_digest` | Matches the static membership `config_digest` |
| `66..74` | 8 | `commit_index` | `u64` LE |
| `74..82` | 8 | `last_applied_index` | `u64` LE, at most `commit_index` |
| `82..90` | 8 | `snapshot_index` | `u64` LE; 0 or at most `commit_index` |
| `90..98` | 8 | `snapshot_term` | Zero iff `snapshot_index == 0`, else nonzero |
| `98..130` | 32 | `snapshot_hash` | Zero iff `snapshot_index == 0`, else the trailing digest of `R9DSSNP\0` |
| `130..146` | 16 | `local_node_id` | Nonzero; member of static voter set |
| `146..154` | 8 | `local_node_incarnation` | `u64` LE, nonzero |
| `154..186` | 32 | `digest` | `BLAKE3("r9 domstate hard\0" \|\| raw[0..154])` |

### 3.2 `R9DSLOG\0` — log entry (109 + `payload_len` bytes; maximum 4,194,413)

| Bytes | Width | Field | Rule |
|---:|---:|---|---|
| `0..8` | 8 | `magic` | Exact `R9DSLOG\0` |
| `8..16` | 8 | `term` | `u64` LE, nonzero |
| `16..24` | 8 | `index` | `u64` LE, nonzero; indices start at 1 and are contiguous |
| `24..56` | 32 | `prev_hash` | Zero iff `index == 1`, else previous entry's `entry_hash` |
| `56` | 1 | `kind` | `NoOp=0`, `Command=1` |
| `57..73` | 16 | `service_request_id` | Zero iff `NoOp`; nonzero `ServiceRequestId` iff `Command` |
| `73..77` | 4 | `payload_len` | `u32` LE; 0 for `NoOp`, 1..=4,194,304 for `Command` |
| `77..77+payload_len` | variable | `payload` | Exact deterministic service-command payload bytes |
| `77+payload_len..109+payload_len` | 32 | `entry_hash` | `BLAKE3("r9 domstate entry\0" \|\| raw[0..77+payload_len])` |

The payload is an opaque-to-Raft bounded byte string owned by the state machine; a golden `AllowanceAcquire` payload begins with command tag `0x01`, the 16-byte `ServiceRequestId`, and the 16-byte `LeaseId`. Maximum log-entry payload is 4,194,304 bytes (4 MiB). The golden chain in the fixture is entry 1 `NoOp` term 1 (`8e4834db7b2fc5109e41ad68ee996dc288b3eb802970cce3d2b675efef603516`), entry 2 current-term `NoOp` term 2 (`7139fee46e8f036753afd074958b3699859076e54281a2ae819b4b4c72c9b74d`), and entry 3 `Command` term 2 (`252aaa34a219766ba65721168747cc85edfa848c771d8ebae7f04e6cd166aab8`).

### 3.3 `R9DSSNP\0` — snapshot (232 + `state_payload_len` + `live_state_len` bytes; maximum 83,886,312)

| Bytes | Width | Field | Rule |
|---:|---:|---|---|
| `0..8` | 8 | `magic` | Exact `R9DSSNP\0` |
| `8..16` | 8 | `last_included_index` | `u64` LE, nonzero |
| `16..24` | 8 | `last_included_term` | `u64` LE, nonzero |
| `24..56` | 32 | `last_included_entry_hash` | Nonzero; matches the included log entry hash |
| `56..72` | 16 | `domain` | Nonzero domain hash |
| `72..88` | 16 | `cluster_id` | Nonzero cluster ID |
| `88..120` | 32 | `config_digest` | Static membership `config_digest` |
| `120..124` | 4 | `state_payload_len` | `u32` LE, 1..=16,777,216 |
| `124..156` | 32 | `state_payload_digest` | `BLAKE3("r9 domstate state\0" \|\| state_payload)` |
| `156..160` | 4 | `live_state_len` | `u32` LE, 1..=67,108,864 |
| `160..192` | 32 | `live_state_digest` | `BLAKE3("r9 domstate live\0" \|\| live_state)` |
| `192..196` | 4 | `live_dedup_reply_count` | `u32` LE, at most 65,536 |
| `196..200` | 4 | `live_dedup_reply_bytes` | `u32` LE, at most 67,108,864; zero iff count is zero, else at least the count |
| `200..200+state_payload_len` | variable | `state_payload bytes` | Canonical replicated state-machine payload, maximum 16 MiB |
| `200+state_payload_len..200+state_payload_len+live_state_len` | variable | `live_state bytes` | Canonical live dedup/session/reply state, maximum 64 MiB |
| `end..end+32` | 32 | `snapshot_digest` | `BLAKE3("r9 domstate snapshot\0" \|\| raw[0..end])` |

Maximum total snapshot size is 232 + 16,777,216 + 67,108,864 = 83,886,312 bytes. The golden snapshot digest is `aa17a0a1e49d84b151d7587ca73d3716414adfaa9701ea1cdafe7a66e81e6153`.

### 3.4 Raft rules and leader/follower behavior

Every append is durable before AppendEntries acknowledgement. By rule, only current-term entries become commit-index candidates by quorum counting. In addition, commit-index persistence precedes deterministic in-order local application, and the commit-index barrier before apply is mandatory. Client success follows both quorum durability and local apply; no leader returns success before the entry is quorum-durable and locally applied. Each new leader appends and commits a current-term no-op before serving anything. The golden log demonstrates the term-2 current-term `NoOp` at index 2 before the term-2 command at index 3.

The vote/term barrier before vote is mandatory: a replica persists term and `voted_for` before granting a vote. Candidate elections use deterministic randomized election timeouts (300..=600 ms) derived only from monotonic time and the seeded election PRNG; heartbeat interval is 50 ms. There are 3 voters and quorum 2. Followers reject bad previous term/index/hash, truncate conflicting uncommitted suffixes, and return `NotLeader { current_term, optional leader NodeId, optional initial-endpoint index }` for client commands; no free-form redirect authority is accepted. `NoQuorum` is retryable and carries no success, no leader hint, and no local fallback; an isolated leader refuses new writes with `NoQuorum`.

Replication and snapshots use authenticated Noise and node credentials. Snapshot transfer and catch-up are authenticated and validated against the static `config_digest`. Compaction triggers at 1,024 new entries or 1 MiB of new log payload, whichever comes first, after the snapshot data barrier -> atomic rename -> parent barrier before covered-log compaction. Snapshot restore is atomic, preserves live replies, and a follower accepts only a snapshot whose `last_included_entry_hash` and digest validate. A leadership change requires a new current-term no-op before serving.

Corruption cases for `R9DSHARD\0`: bad magic, length other than 186, reserved/boolean corruption (`voted_for_present` outside 0..1), absent node with nonzero `voted_for`, zero term, `last_applied_index > commit_index`, snapshot fields inconsistent with zero/nonzero `snapshot_index`, `snapshot_index > commit_index`, zero local node or incarnation, or trailing digest mismatch.

Corruption cases for `R9DSLOG\0`: bad magic, truncated/trailing bytes, term or index zero, nonzero `prev_hash` at index 1, broken previous-hash chain, kind outside 0..1, `NoOp` with nonzero request ID or payload, `Command` with zero request ID, payload length outside bounds or mismatching exact length, or `entry_hash` mismatch. Torn, uncommitted, bad-hash, trailing, and uncommitted records never become committed.

Corruption cases for `R9DSSNP\0`: bad magic, truncated/trailing bytes, zero index/term/domain/cluster/config/entry hash, state payload length outside 1..=16,777,216, live state length outside 1..=67,108,864, reply count over 65,536, reply bytes over 64 MiB or inconsistent with count, mismatched state/live/snapshot digests, or `last_included_entry_hash` not matching the covered entry.

## 4. Service commands and retention

Canonical state-machine commands are `AllowanceAcquire`, `AllowanceRenew`, `AllowanceReturn`, `MeterSnapshot`, `DetachedPut`, `DetachedAdopt`, `DetachedExpire`, `OperationBackup`, `OperationWaitHighWater`, `MigrationPrepare`, `MigrationCommit`, and `MigrationAbort`. Each carries a nonzero `ServiceRequestId` and is deduplicated at the state-machine boundary: a duplicate returns the stored reply under the current transport and never re-executes the command. State-machine request replies are retained at 65,536 entries and 64 MiB of reply bytes per `(NodeId, node_incarnation)` in snapshots; exhaustion refuses new commands before effect and never silently evicts.

Service commands return structured status and optional leader information; `NotLeader` carries `{ current_term, optional leader NodeId, optional initial-endpoint index }`, and `NoQuorum` is retryable with no success or leader hint. Commands are leader-only; follower submission returns `NotLeader` or `NoQuorum`. Status replies for allowance, detached sessions, and migration transactions include only public identifiers, terms/indices, states, and expiry/fencing counters; they never expose secrets, Noise keys, raw capability tokens, `Arc`s, VFS trait objects, or raw monotonic timestamps.

## 5. Allowance lease record `R9DSLES\0`

`R9DSLES\0` is a fixed 268-byte allowance lease. Its field order is normative.

| Bytes | Width | Field | Rule |
|---:|---:|---|---|
| `0..8` | 8 | `magic` | Exact `R9DSLES\0` |
| `8..24` | 16 | `domain` | Serving domain nonzero |
| `24..40` | 16 | `issuer_id` | Serving issuer nonzero |
| `40` | 1 | `owner.kind` | `0=Anonymous`, `1=DomainMember`, `2=Federated`, `3=System` |
| `41..43` | 2 | `owner.provider_slot` | `u16` LE; 0 for local/domain member, nonzero for federated |
| `43..51` | 8 | `owner.uid` | `u64` LE; zero for anonymous/system, nonzero for user kinds |
| `51..67` | 16 | `serving_node_id` | Nonzero `NodeId` |
| `67..75` | 8 | `node_incarnation` | `u64` LE, nonzero |
| `75..91` | 16 | `lease_id` | Nonzero `LeaseId` |
| `91..99` | 8 | `commit_term` | `u64` LE, nonzero |
| `99..107` | 8 | `commit_index` | `u64` LE, nonzero |
| `107..115` | 8 | `policy_seq` | `u64` LE, nonzero |
| `115..123` | 8 | `meter_generation` | `u64` LE, nonzero |
| `123..131` | 8 | `gcra_cursor_rel_ns` | Relative GCRA cursor duration in nanoseconds |
| `131..139` | 8 | `gcra_debt_rel_ns` | Relative GCRA debt duration in nanoseconds |
| `139..147` | 8 | `byte_headroom_grant` | `u64` LE byte headroom grant |
| `147..155` | 8 | `op_headroom_grant` | `u64` LE operation headroom grant |
| `155..163` | 8 | `fid_headroom_grant` | `u64` LE stateful-FID headroom grant |
| `163..171` | 8 | `issue_unix_ms` | Absolute Unix ms, nonzero |
| `171..179` | 8 | `expiry_unix_ms` | Absolute Unix ms, exactly `issue_unix_ms + 30,000` |
| `179..187` | 8 | `remaining_monotonic_budget_ns` | Remaining serving-node monotonic budget in ns, at most 30,000,000,000 |
| `187` | 1 | `state` | `Active=0`, `Renewing=1`, `Returning=2`, `Expired=3`, `Revoked=4` |
| `188..204` | 16 | `acquire_request_id` | Nonzero `ServiceRequestId` |
| `204..220` | 16 | `renew_request_id` | Zero if never renewed, else nonzero request ID |
| `220..236` | 16 | `return_request_id` | Zero if never returned, else nonzero request ID |
| `236..268` | 32 | `digest` | `BLAKE3("r9 domstate lease\0" \|\| raw[0..236])` |

No absolute local monotonic TAT is serialized; all local meter time is relative debt/cursor duration plus a bounded remaining monotonic budget. The golden lease vector is `lease.record_hex`, state `Renewing=1`, digest `1e9f91658fd52dc9a21dc06c1d20504d8aa189cd47cf15f44fc301585998d73f`.

There is one outstanding lease per owner per serving node. Acquisition, renewal, and return retries return the original result and never mint another grant. A new incarnation cannot acquire while the previous incarnation's lease is outstanding. A spent or expired lease refuses new data operations until a quorum-backed renewal arrives; control remains exempt and there is no local fallback. Retries are idempotent by acquire/renew/return request IDs. Valid transitions are `Active -> Renewing -> Active`, `Active|Renewing -> Returning -> Expired`, `Active|Renewing -> Expired`, and `Active|Renewing|Returning -> Revoked`; terminal `Expired`/`Revoked` never return to `Active`, and renewal creates no second outstanding grant.

Allowance timing: lease TTL is 30,000 ms (30 s); renewal starts after 10,000 ms (10 s) of lease age (20 s before expiry); a failed renewal leaves the existing allowance usable only until expiry; unreported expired bytes and operations are treated as spent. A departed node incarnation is quarantined for 90,000 ms (90 s) before its lease may be administratively reclaimed. Local meter snapshots and crash-liability checkpoints occur every 5,000 ms (5 s) and on clean shutdown; the checkpoint records the maximum spend until the next checkpoint and recovery charges that whole window before resuming, so a stale snapshot cannot respend credit. Maximum accepted source/destination wall-clock skew is 2,000 ms; backwards wall-clock observations fail closed for new lease/adoption/migration writes until explicitly re-based.

FID grant is headroom, not a consumable count; open-FID accounting uses the domain open-FID count: opening one FID moves one slot out of lease headroom into the domain open-FID count, where it remains through lease expiry and detach. Only unused headroom returns or expires. Clunk or session expiry releases used slots; migration moves used slots atomically without a release/reacquire window; policy narrowing blocks new opens without destroying existing FIDs. The open-FID count survives lease expiry and detach.

Serving nodes maintain one shared local `DomainQuotaClient` view per serving authority across all exports and connections; `set_rbac_policy` never creates a private replacement table. Anonymous connection creation atomically allocates the next free domain-coordinated child in `0..=31` under one aggregate parent and fails closed when none is available. Congestion scales derive from the serving node's own `RateRingSnapshot` and are published coherently through `set_quota_scales`; all four QoS classes and `ELASTIC_BORROW` remain enforced, and anonymous bulk with `DENY_BULK_ON_CONGESTION` defers only within the existing request/deadline and one-second pace bound before returning the quota error.

Corruption cases for `R9DSLES\0`: bad magic, length other than 268, trailing bytes, zero IDs/term/index/policy/meter generation, invalid owner kind or owner field consistency, expiry not equal to `issue + 30,000 ms`, remaining budget over 30 s, state outside 0..=4, zero acquire ID, `Renewing` without a renew ID, `Returning` without a return ID, or trailing digest mismatch.

## 6. Logical session record `R9DSSES\0`

`R9DSSES\0` is a variable-length logical session record with a 399-byte fixed header, three digested state blobs, and a 32-byte trailing digest (431 + `fid_state_len` + `stream_state_len` + `dedup_reply_refs_len` bytes; maximum 393,647).

| Bytes | Width | Field | Rule |
|---:|---:|---|---|
| `0..8` | 8 | `magic` | Exact `R9DSSES\0` |
| `8..24` | 16 | `export_id` | Nonzero stable export ID |
| `24..40` | 16 | `logical_session_id` | Nonzero stable session ID |
| `40..48` | 8 | `session_version` | `u64` LE, nonzero; initial value 1, increments once on successful same-node adoption, restart resume, or cross-node commit |
| `48..64` | 16 | `domain` | Serving domain nonzero |
| `64..80` | 16 | `issuer_id` | Serving issuer nonzero |
| `80` | 1 | `owner.kind` | Same owner kinds as the lease |
| `81..83` | 2 | `provider_slot` | `u16` LE |
| `83..91` | 8 | `owner_uid` | `u64` LE |
| `91..123` | 32 | `identity_binding_digest` | `BLAKE3("r9 domstate identity\0" \|\| canonical identity/policy binding)` |
| `123..155` | 32 | `policy_binding_digest` | `BLAKE3("r9 domstate policy\0" \|\| canonical policy binding)` |
| `155..171` | 16 | `serving_node_id` | Nonzero current owner node |
| `171..179` | 8 | `serving_node_incarnation` | `u64` LE, nonzero |
| `179..187` | 8 | `quota_gcra_debt_rel_ns` | Relative quota GCRA debt duration |
| `187..195` | 8 | `quota_byte_debt` | Relative byte debt |
| `195..203` | 8 | `quota_op_debt` | Relative operation debt |
| `203..235` | 32 | `selector_digest` | `BLAKE3("r9 domstate selector\0" \|\| current 32-byte selector)`; raw selector is never serialized |
| `235..243` | 8 | `selector_generation` | `u64` LE, nonzero |
| `243..251` | 8 | `detached_at_unix_ms` | Absolute Unix ms; zero iff attached |
| `251..259` | 8 | `expires_at_unix_ms` | Zero iff attached; otherwise exactly `detached_at_unix_ms + 300,000` |
| `259..267` | 8 | `detached_at_service_generation` | Zero iff attached; nonzero service generation iff detached |
| `267..275` | 8 | `operation_journal_high_water_mark` | `u64` LE journal high-water mark |
| `275..283` | 8 | `fencing_generation` | `u64` LE, nonzero |
| `283..287` | 4 | `fid_state_len` | `u32` LE, 0..=262,144 |
| `287..319` | 32 | `fid_state_digest` | `BLAKE3("r9 domstate session fids\0" \|\| fid_state)` |
| `319..323` | 4 | `stream_state_len` | `u32` LE, 0..=65,536 |
| `323..355` | 32 | `stream_state_digest` | `BLAKE3("r9 domstate session streams\0" \|\| stream_state)` |
| `355..359` | 4 | `dedup_reply_ref_count` | `u32` LE, at most 4,096 |
| `359..363` | 4 | `dedup_reply_ref_bytes` | `u32` LE, at most 67,108,864 |
| `363..367` | 4 | `dedup_reply_refs_len` | `u32` LE, exactly `dedup_reply_ref_count * 16` |
| `367..399` | 32 | `dedup_reply_refs_digest` | `BLAKE3("r9 domstate session replies\0" \|\| dedup_reply_refs)` |
| `399..399+fid_state_len` | variable | `fid_state` | Canonical FID/path/object/mode/format/lease state |
| `next..+stream_state_len` | variable | `stream_state` | Canonical committed stream cursors and credit |
| `next..+dedup_reply_refs_len` | variable | `dedup_reply_refs` | Sorted unique nonzero 16-byte `OperationId` references to deduplicated replies |
| `end..end+32` | 32 | `digest` | `BLAKE3("r9 domstate session\0" \|\| raw[0..end])` |

The session record carries stable export/session identities and version, complete identity and policy binding digests, FID/path/object/mode/format/lease state, committed stream cursors/credit, relative quota debt, selector state, absolute expiry, detached service generation, operation-journal high-water mark, fencing generation, and deduplicated reply references. Secrets, Noise keys, raw capability tokens, `Arc`s, VFS trait objects, and raw monotonic timestamps are forbidden and are never serialized. Durable detached records carry `detached_at_unix_ms`, `expires_at_unix_ms = detached_at_unix_ms + 300,000`, and `detached_at_service_generation`; cross-node expiry uses the service's absolute time so downtime counts. Maximum accepted source/destination wall-clock skew is 2,000 ms; a backwards wall-clock observation fails closed rather than clamping. The golden session record is `session.record_hex` with digest `ff40a47a1c2577ac78b6dbb2869b0e8486f409f83ee4b2ba54cfa509a4da80dc`.

Selector consumption/rotation and adoption reply persistence are atomic. Same-node restart may resume a valid unexpired session and allowance from the local durable copy without waiting for the service. Cross-node adoption always requires the quorum copy, fencing generation, required operation-journal high-water mark, and reconciliation of every pending intent; the old source is fenced before new effects. If the local journal was lost before its required backup committed, cross-node recovery fails closed rather than inventing an outcome. Snapshot compaction retains every reply whose session is live.

Corruption cases for `R9DSSES\0`: bad magic, truncated/trailing bytes, zero export/session/domain/issuer/node ID, zero session version or fencing generation, invalid owner kind, zero identity/policy/selector digest, selector generation zero, detached fields inconsistent (expiry not exactly +300,000 ms, attached fields nonzero, detached service generation zero), FID state over 256 KiB, stream state over 64 KiB, dedup count over 4,096, reply bytes over 64 MiB, refs length not `count * 16`, unsorted/duplicate/zero refs, or any blob/trailing digest mismatch.

## 7. Operation journal record `R9DSOPR\0`

Every record starts with the same 97-byte header, followed by kind-specific fields and a trailing digest.

| Bytes | Width | Field | Rule |
|---:|---:|---|---|
| `0..8` | 8 | `magic` | Exact `R9DSOPR\0` |
| `8` | 1 | `kind` | `Intent=1`, `Completion=2`, `Fence=3` |
| `9..25` | 16 | `export_id` | Nonzero |
| `25..41` | 16 | `logical_session_id` | Nonzero |
| `41..57` | 16 | `operation_id` | Nonzero `OperationId` |
| `57..65` | 8 | `session_version` | `u64` LE, nonzero |
| `65..97` | 32 | `request_fingerprint` | `BLAKE3("r9 aead op fingerprint\0" \|\| opcode_le_u16 \|\| canonical_operation)` |

**Intent (`kind=1`), 215 + `canonical_operation_len` bytes:**

| Bytes | Width | Field | Rule |
|---:|---:|---|---|
| `97..99` | 2 | `opcode` | Mutating opcode `u16` LE |
| `99..103` | 4 | `dev` | `u32` LE stable backend device |
| `103..107` | 4 | `devno` | `u32` LE stable backend device number |
| `107..115` | 8 | `qid_path` | `u64` LE stable backend object path; `qid.vers` excluded |
| `115..131` | 16 | `quota_reservation_id` | Nonzero reservation ID |
| `131..163` | 32 | `expected_preconditions_digest` | `BLAKE3("r9 domstate preconditions\0" \|\| canonical preconditions)` nonzero |
| `163..179` | 16 | `backend_token` | Nonzero reconciliation token; not a session capability token |
| `179..183` | 4 | `canonical_operation_len` | `u32` LE, 1..=1,048,576 |
| `183..183+len` | variable | `canonical_operation` | Canonical operation bytes used in the fingerprint |
| `183+len..215+len` | 32 | `digest` | `BLAKE3("r9 domstate opr\0" \|\| raw[0..183+len])` |

**Completion (`kind=2`), 139 + chunk records + 32 bytes:**

| Bytes | Width | Field | Rule |
|---:|---:|---|---|
| `97..105` | 8 | `actual_bytes` | `u64` LE actual bytes charged |
| `105..113` | 8 | `actual_ops` | `u64` LE operations charged |
| `113..117` | 4 | `actual_fid_delta` | Signed little-endian `i32` net FID accounting change |
| `117..133` | 16 | `quota_reservation_id` | Must match the intent reservation |
| `133..137` | 4 | `reply_total_len` | `u32` LE, 0..=16,777,216 |
| `137..139` | 2 | `reply_chunk_count` | 0 iff total is zero, else 1..=256 |
| `139..end` | variable | `reply_chunks` | Repeated `chunk_len:u32` (1..=65,536) followed by exact bytes; chunk lengths sum to `reply_total_len` |
| `end..end+32` | 32 | `digest` | `BLAKE3("r9 domstate opr\0" \|\| raw[0..end])` |

**Fence (`kind=3`), 166 + `detail_len` bytes:**

| Bytes | Width | Field | Rule |
|---:|---:|---|---|
| `97..129` | 32 | `unresolved_intent_digest` | Trailing digest of the unresolved Intent record; nonzero |
| `129` | 1 | `reason` | `1=CompletionBarrierFailed`, `2=BackendIndeterminate`, `3=BackendUnsupported`, `4=OperatorFence` |
| `130..134` | 4 | `detail_len` | `u32` LE, 0..=1,024 |
| `134..134+len` | variable | `detail` | Valid UTF-8 diagnostic detail |
| `134+len..166+len` | 32 | `digest` | `BLAKE3("r9 domstate opr\0" \|\| raw[0..134+len])` |

Per session bounds are 4,096 operation records, 64 MiB total stored semantic-reply bytes, and 16 MiB per reply; per-reply completion chunks are at most 65,536 bytes with at most 256 chunks and total lengths checked before allocation. Exhaustion rejects new mutations with `operation journal full`; silent eviction is forbidden. Completed records live for the active session plus its 300-second detached lifetime. All unresolved intents are never retired or collected by TTL or capacity, and an ORCLOSE FID is never expired while its outcome is unresolved.

The two ordered barriers place the intent barrier before the backend effect and the semantic-reply barrier after the effect; the normal local sequence is intent barrier -> one backend apply with reconciliation token -> semantic-reply barrier -> reservation settlement -> response -> asynchronous backup. Intent failure prevents backend calls and releases quota. A completion failure after an effect fences the session/export for reconciliation; it is never an ordinary failure and never rolls quota back as though no effect occurred.

Backend reconciliation is exactly `reconcile(intent) -> NotApplied | Applied(semantic_reply) | RetryLater`. `NotApplied` revalidates current authority and quota and allows one fresh apply under the same operation ID. `Applied` includes terminal errors, short/partial outcomes, and session effects and is persisted without applying again. `RetryLater` keeps the affected session/export fenced. Unsupported or indeterminate reconciliation refuses AEAD mutations and fails closed. Content comparison is not proof and blind replay is never allowed; a mutable backend must atomically associate `(session_id, operation_id)` with the mutation and provide authoritative reconciliation, or its AEAD mutations are refused. Test doubles implement this same interface. The golden Intent, Completion, and Fence records are `operation_journal.{intent,completion,fence}.record_hex`; the fence's `unresolved_intent_digest` equals the Intent trailing digest `e1bf954bd375cd978ee2239022db1445a562db04327b6ee61ab1b598e539227f`.

Corruption cases for `R9DSOPR\0`: bad magic, kind outside 1..=3, truncated/trailing bytes, zero scope/operation ID or session version, zero fingerprint, nonmutating opcode, zero reservation/preconditions/backend token, zero or out-of-bounds canonical operation, chunk sum mismatch, chunk larger than 65,536 or count over 256, reply over 16 MiB, zero unresolved intent digest, reason outside 1..=4, detail longer than 1,024 or invalid UTF-8, or any trailing digest mismatch.

## 8. Certified migration transaction `R9DSMIG\0`

`R9DSMIG\0` is a fixed 385-byte migration transaction record.

| Bytes | Width | Field | Rule |
|---:|---:|---|---|
| `0..8` | 8 | `magic` | Exact `R9DSMIG\0` |
| `8..24` | 16 | `migration_id` | Nonzero `MigrationId` |
| `24..40` | 16 | `prepare_request_id` | Nonzero `ServiceRequestId` |
| `40..56` | 16 | `commit_request_id` | Zero unless committed, nonzero iff `Committed` |
| `56..72` | 16 | `abort_request_id` | Zero unless aborted, nonzero iff `Aborted` |
| `72..88` | 16 | `domain` | Serving domain nonzero |
| `88..104` | 16 | `cluster_id` | Cluster ID nonzero |
| `104..120` | 16 | `src_node_id` | Nonzero source `NodeId` |
| `120..128` | 8 | `src_node_incarnation` | `u64` LE, nonzero |
| `128..144` | 16 | `dst_node_id` | Nonzero destination `NodeId`, different from source |
| `144..152` | 8 | `dst_node_incarnation` | `u64` LE, nonzero |
| `152..168` | 16 | `export_id` | Nonzero export ID |
| `168..184` | 16 | `logical_session_id` | Nonzero session ID |
| `184..192` | 8 | `expected_session_version` | `u64` LE, nonzero |
| `192..200` | 8 | `batch_nonce` | `u64` LE, nonzero LIVE_SWAP batch nonce |
| `200..232` | 32 | `caller_context_digest` | `BLAKE3("r9 domstate caller ctx\0" \|\| canonical authenticated caller context)` |
| `232..264` | 32 | `live_swap_request_fingerprint` | `BLAKE3("r9 domstate live swap\0" \|\| complete LIVE_SWAP request bytes)` |
| `264..296` | 32 | `fid_stream_state_digest` | `BLAKE3("r9 domstate fid stream\0" \|\| canonical FID/stream state)` |
| `296..304` | 8 | `required_bytes` | `u64` LE required resource vector bytes |
| `304..312` | 8 | `required_ops` | `u64` LE required operations |
| `312..320` | 8 | `required_fids` | `u64` LE required FIDs |
| `320..328` | 8 | `required_streams` | `u64` LE required streams |
| `328..336` | 8 | `operation_journal_high_water_mark` | `u64` LE required journal high-water mark |
| `336..344` | 8 | `issued_unix_ms` | Absolute Unix ms, nonzero |
| `344..352` | 8 | `expires_unix_ms` | Exactly `issued_unix_ms + 30,000` (30 s ticket TTL) |
| `352` | 1 | `state` | `Prepared=0`, `Committed=1`, `Aborted=2` |
| `353..385` | 32 | `digest` | `BLAKE3("r9 domstate migration\0" \|\| raw[0..353])` |

Only destination migd may initiate `MigrationPrepare`. The destination migd must authenticate as the same full user principal with fresh node credentials for source and destination, current canonical CRL/publication, and WRITE on the exact service scope. Source initiation, anonymous identity, mismatched principal, stale CRL or publication, wrong cluster, or peer-only assertion is invalid. The existing handoff proof remains source/destination/nonce proof; the replicated transaction supplies the missing full-request/session binding and never receives the raw capability token.

Prepare is quorum-committed before source proof minting; the source validates the complete batch and mints the handoff proof, and the destination reserves resources before submitting the magic-tagged batch with ticket and authenticated `ReclaimCallerCtx`. Commit atomically changes the owner and used-FID accounting, fences the old source, rotates selector/handle generation while preserving lease generations and with no unrelated lease revokes, and activates only after quorum commit and local observation. Commit/abort retries return the stored result. Abort is destination-only while uncommitted and drives the source rollback/thaw path. Any unticketed, stale, wrong-node, wrong-principal, revoked, active, or ambiguous batch remains rejected. Plain detached rebind is not LIVE_SWAP. The golden records are `migration.records` for `Prepared`, `Committed`, and `Aborted`; the Prepared live-swap request fingerprint is `52af8283c854d8f18f7562e8147a71d8f9c7b6b9dfa2750fe0012d2359323f2e`.

Corruption cases for `R9DSMIG\0`: bad magic, length other than 385, trailing bytes, zero migration/prepare/domain/cluster/node/export/session IDs or incarnations, identical source and destination NodeIds, zero session version/nonce, wrong caller/live-swap/FID-stream digest, expiry not equal to `issued + 30,000 ms`, state outside 0..=2, commit ID present in Prepared/Aborted or abort ID present in Committed, request bytes whose recomputed fingerprint differs from `live_swap_request_fingerprint`, or trailing digest mismatch.

**Implementation status (`06-22`).** The canonical `R9DSMIG\0` codec and canonical digest helpers are in `sys/src/lib/r9-domstate`; `DomstateService` enforces destination-`migd` authorization, Prepare/Commit/Abort idempotency, source fencing and atomic per-node used-FID accounting move in `sys/src/libstd_r9/examples/domstate/src/state.rs`; `port::reclaim_batch` validates the non-forgeable ticket (`EXT_MIGRATION_TICKET`, advisory bit 15, exact 385-byte value in a 392-byte record), the `ExportSession` lifecycle/rollback/adoption is in `port/src/exportfs.rs`, and `migd` has the ticketed transaction/engine in `sys/src/libstd_r9/examples/migd/src/domstate.rs` and `engine.rs`. Host/model tests cover the ticket/rollback/revocation policy, domstate transaction retries/accounting, the three named certified-migration checks (`port/tests/certified_live_swap.rs`), and migd ticketed prepare/commit/abort. The live certified migration venue is **SKIPPED / not claimed**: production `migd --migrate` still uses the separate legacy classic transport and the three-replica certified-export harness has not been run; `DIST-20` remains open.

## 9. Real durability-barrier semantics

`fsync`/`sync_all` means all preceding file data and metadata for the open FID are durable. `datasync`/`sync_data` means at least preceding data is durable and may use the same stronger whole-FID barrier. Mounted files complete the backend `Tsync`; raw #S uses a proven write-through contract or completed FLUSH/FUA. Unsupported or unknown durability returns `ErrorKind::Unsupported`, never success.

Atomic replacement is write temp -> temp barrier -> rename -> parent-directory barrier. The WAL order is intent barrier -> effect -> reply barrier -> response. The Raft order is vote/term barrier before vote, log append durability before AppendEntries acknowledgement, commit-index barrier before apply, and snapshot data barrier -> atomic rename -> parent barrier before covered-log compaction. A client-visible success is never returned before the required barriers complete. Torn or uncommitted records never become committed, and recovery ignores uncommitted suffix records while rejecting corrupt or trailing records.

**Implementation and venue status.** `06-17` supplies the fd-52 `SYNC` ABI, per-backend durability capability matrix and real FLUSH/FUA barriers; `06-18`/`06-19` supply the durable Raft/log/snapshot and domstate storage barriers; `06-21` supplies the durable operation WAL intent/reply barriers. Host crash-model tests and the QEMU forced-cut gates (`boot-r9-durability-powerfail-a64`, and `boot-r9-durability-powerfail-x64` on the recorded x86_64 KVM venue) cover host/QEMU ordering and recovery. A host process kill or QEMU forced cut proves crash recovery for that venue only; physical NVMe/SD power loss, real power-cut media durability, and minimega or physical-network venues are **not claimed** and remain explicitly unverified.

## 10. Clock, cadence, and retention table

| Constant | Value | Meaning |
|---|---:|---|---|
| Detached session TTL | 300,000 ms (300 s) | Absolute durable expiry `detached_at_unix_ms + 300,000`; 32 detached sessions per listener |
| Allowance lease TTL | 30,000 ms (30 s) | `expiry_unix_ms = issue_unix_ms + 30,000`; failed renewal usable only until expiry |
| Renewal start | 10,000 ms (10 s) | Renewal begins after 10 s of lease age, 20 s before expiry |
| Departed-incarnation quarantine | 90,000 ms (90 s) | Before administrative reclamation of a departed incarnation's lease |
| Snapshot/checkpoint cadence | 5,000 ms (5 s) | Local meter snapshots and crash-liability checkpoints, plus clean shutdown |
| Maximum accepted clock skew | 2,000 ms | Source/destination wall clock; beyond it or backwards clock fails closed |
| Raft heartbeat | 50 ms | Monotonic-time leader heartbeat |
| Election timeout | 300..=600 ms | Deterministic randomized timeout, monotonic time |
| Raft membership | 3 voters, quorum 2 | Signed static three-member configuration |
| Log compaction | 1,024 new entries or 1 MiB of new log payload | Whichever comes first; after snapshot barriers |
| Operation backup batching | 64 records, 256 KiB, or 50 ms | Whichever comes first; ordinary backup never blocks local mutation |
| Operation journal bounds | 4,096 operation records, 64 MiB total reply bytes, 16 MiB per reply | Per session; exhaust refuses before effect, never silently evicts |
| Service reply retention | 65,536 replies, 64 MiB reply bytes | Per `(NodeId, node_incarnation)` in snapshots |
| Anonymous fairness children | 0..=31 (32 children) | Domain-coordinated next free child under one aggregate parent |
| Migration ticket TTL | 30,000 ms (30 s) | `expires_unix_ms = issued_unix_ms + 30,000` |
| Signed membership bound | 4,096 bytes | Canonical crypto backend checked bound for complete signed input |

## 11. Certified multipath offer

The certified multipath offer is exactly FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH (`0x27`). `FEAT_OPERATION_ID` (`0x40`, bit 6) is added only when the operation journal is genuinely available. A multipath-required mount fails without the negotiated bit and explicit `datagram_mesh`; metadata and control remain single-path. Only independent BulkPage work round-robins healthy authenticated routes; stream affinity persists while healthy and failover preserves identical sealed inner bytes with a fresh outer shim. Metadata and Control never change paths; TCP multipath and multiple outstanding frames per stream remain forbidden.

## 12. Golden hexadecimal references

Every golden record and its tamper cases are in the [contract vectors](../protocols/fixtures/d17-d31-contract-v1.json).

| Record | Fixture golden path | Deterministic hex reference |
|---|---|---|
| `R9DSMBR\0` | `membership.record_hex` | `membership.config_digest_hex` = `40703833115b6e4d672952452064e8e60ef2c8e8b6d8353d58fdf1e01cfd6dc8`; `canonical_tbs_hex`, `public_key_hex`, `signature_hex`, `tamper` |
| `R9DSHARD\0` | `raft.hard_state.record_hex` | `8c2d4c79ed2c0cf0f40e096b6377ce9fb04ce92db60119888cb05c7eacd0f4ac`; `raft.hard_state.tamper` |
| `R9DSLOG\0` | `raft.log_entries[*].record_hex` | entry hashes `8e4834db7b2fc5109e41ad68ee996dc288b3eb802970cce3d2b675efef603516`, `7139fee46e8f036753afd074958b3699859076e54281a2ae819b4b4c72c9b74d`, `252aaa34a219766ba65721168747cc85edfa848c771d8ebae7f04e6cd166aab8`; `tamper` |
| `R9DSSNP\0` | `raft.snapshot.record_hex` | `aa17a0a1e49d84b151d7587ca73d3716414adfaa9701ea1cdafe7a66e81e6153`; `raft.snapshot.tamper` |
| `R9DSLES\0` | `lease.record_hex` | `1e9f91658fd52dc9a21dc06c1d20504d8aa189cd47cf15f44fc301585998d73f`; `lease.tamper` |
| `R9DSSES\0` | `session.record_hex` | `ff40a47a1c2577ac78b6dbb2869b0e8486f409f83ee4b2ba54cfa509a4da80dc`; `session.inputs` and `session.tamper` |
| `R9DSOPR\0` | `operation_journal.intent.record_hex`, `operation_journal.completion.record_hex`, `operation_journal.fence.record_hex` | unresolved Intent digest `e1bf954bd375cd978ee2239022db1445a562db04327b6ee61ab1b598e539227f`; each record has `tamper` |
| `R9DSMIG\0` | `migration.records[*].record_hex` | Prepared live-swap request fingerprint `52af8283c854d8f18f7562e8147a71d8f9c7b6b9dfa2750fe0012d2359323f2e`; per-record `tamper` and `request_tamper` |

## 13. Named Verification Matrix

Every row below is the stable contract test name, owner plan, venue, fault-injection point, and pass assertion. Host/model evidence is distinct from live, QEMU, and physical venues; an unavailable venue is recorded skipped, never pass, never relabeled as another tier.

| Stable test/check name | Owner | Venue | Fault-injection point | Required pass assertion |
|---|---|---|---|---|
| `CONTRACT_OPERATION_ID_GOLDEN` | 06-16 | host docs/vector | Golden TLV/fingerprint fixture validation and strict negative records | Bit 11/24-byte record, bit 6, msize, strict negatives match golden bytes |
| `CONTRACT_CLASSIFICATION_TOTAL` | 06-16 | host docs/vector | Classifier table completeness across opcodes and compound shapes | Every opcode/compound shape has exactly one classifier result |
| `CONTRACT_SERVICE_RECORD_GOLDEN` | 06-16 | host docs/vector | Golden/tamper record decoding for membership, Raft, lease, session, operation, and migration | Membership/Raft/lease/session/operation/migration bytes and tamper cases match |
| `HOST_DURABILITY_UNSUPPORTED_NEVER_OK` | 06-17 | host | Unsupported file, device, or backend sync path | Unsupported file/device/backend returns `Unsupported`; no durable success |
| `HOST_DURABILITY_BARRIER_ORDER` | 06-17 | host crash model | Crash-model cut at each temp/data, rename/metadata, intent/reply, vote/log/snapshot barrier | Temp/data, rename/metadata, intent/reply, vote/log/snapshot barriers occur in contract order |
| `HOST_DURABILITY_TORN_RECORD_REFUSAL` | 06-17 | host crash model | Injected torn, bad-hash, trailing, and uncommitted records | Torn, bad-hash, trailing, and uncommitted records are rejected/ignored as specified |
| `LIVE_DURABILITY_POWERFAIL_X64` | 06-17 | q35 QEMU raw block + Fossil | Forced QEMU power cut immediately after each acknowledged barrier | Every acknowledged barrier survives forced QEMU power cut; unacknowledged suffix is not committed |
| `LIVE_DURABILITY_POWERFAIL_A64` | 06-17 | aarch64 virt QEMU raw block + Fossil | Forced QEMU power cut immediately after each acknowledged barrier | Same cut matrix as x64; unsupported media fails closed |
| `RAFT_ELECTION_SAFETY` | 06-18 | deterministic three-node model | Split votes, concurrent candidates, and partition timing | At most one leader per term; split votes recover |
| `RAFT_LOG_MATCHING_AND_LEADER_COMPLETENESS` | 06-18 | deterministic model | Bad previous term/index/hash and stale candidate probes | Bad prev term/index/hash and stale candidates are rejected |
| `RAFT_CURRENT_TERM_NOOP_REQUIRED` | 06-18 | deterministic model | New leader service request before current-term no-op commit/apply | New leader serves nothing before current-term no-op quorum commit/apply |
| `RAFT_APPEND_ACK_DURABLE` | 06-18 | crash store | Crash-store cut before and after append vote/log/commit barriers | No acknowledgement precedes durable append; restart preserves vote/log/commit state |
| `RAFT_QUORUM_COMMIT_AND_NO_QUORUM` | 06-18 | two/three-node model | Isolate leader from quorum with two of three replicas available | Two replicas commit/apply; isolated leader returns retryable NoQuorum |
| `RAFT_RESTART_DURING_COMMIT` | 06-18 | crash-injection model | Restart/cut injection during commit-index persistence and apply | Every cut yields in-order, at-most-once application and a consistent commit index |
| `RAFT_SNAPSHOT_RESTORE_CATCHUP` | 06-18 | two/three-node model | Snapshot restore cut, follower catch-up, and live reply retention | Atomic snapshot restore and authenticated follower catch-up preserve live replies |
| `RAFT_STATIC_MEMBERSHIP_ONLY` | 06-18 | host/model | Bad signer/digest/sequence, dynamic-change attempt, wiped-voter restart, and online replacement | Bad signer/digest/sequence, dynamic change, wiped-voter restart, and online replacement refuse |
| `RAFT_DETERMINISTIC_FAULT_SEEDS` | 06-18 | seeded model | Seeded partition/delay/loss/duplication/restart schedules | Partition/delay/loss/duplication/restart seeds preserve safety and converge when healed |
| `DOMSTATE_AUTHENTICATED_API` | 06-19 | three-node host integration | Noise/auth failure, stale CRL, wrong scope, duplicate request, follower, and no-quorum probes | Noise, node credentials, fresh CRL, exact svc scope, dedup, NotLeader and NoQuorum pass |
| `DOMSTATE_ONE_REPLICA_LOSS` | 06-19 | three-node integration | Kill one replica, then kill two replicas, and inject a discovery outage | Writes succeed after one loss and refuse after quorum loss; discovery outage does not break quorum |
| `DOMSTATE_OFFLINE_REPLACEMENT` | 06-19 | offline three-node integration | Stop all voters, install higher-sequence record and snapshot, then attempt wiped-node self-rejoin | Signed higher-sequence static set plus snapshot replaces a voter; wiped node never self-rejoins |
| `ALLOWANCE_TWO_NODE_AGGREGATE` | 06-20 | two serving nodes + three replicas | Concurrent two-node spend against domain totals and one lease per owner/node | Bytes/ops/FIDs cannot bypass domain totals; overshoot stays within one outstanding lease per owner/node |
| `ALLOWANCE_RENEW_RETURN_EXPIRE` | 06-20 | two-node fault model | Retry acquire/renew/return, expire without report, and exercise control during exhaustion | Retry never double-grants; spent/expired lease fails closed; control progresses |
| `ALLOWANCE_FID_COUNT_SURVIVES_EXPIRY` | 06-20 | two-node model | Lease expiry/detach with open FIDs and unused headroom return versus used slots | Used FIDs remain charged through detach/expiry; only unused headroom returns |
| `ALLOWANCE_CRASH_LIABILITY` | 06-20 | restart model | Restart from stale checkpoint and compare the charged liability window | Recovery charges the full bounded checkpoint window; stale snapshots cannot respend credit |
| `ANON_DOMAIN_CHILDREN_AND_CONGESTION` | 06-20 | two-node/live guest | Connection churn, exhausted 32 children, heavy congestion, elastic borrow, and control progress | Next child 0..31 is domain-coordinated; parent bound, four classes, elastic borrow, bulk defer/refuse, control progress hold |
| `OPID_MISSING_CONFLICT_OLD_FEATURE` | 06-21 | kernel + userland host | Missing/zero/mismatched ID and absent feature on each required opcode | Missing/zero/mismatched ID and missing feature fail before effect on every required opcode |
| `OPID_SEMANTIC_REPLAY` | 06-21 | host AEAD peers | Duplicate with new tag/keys after prior completion and raw-frame/token/nonce capture check | Duplicate gets semantic reply with current tag/keys, never old sealed bytes/token/nonce |
| `OPID_SINGLE_FLIGHT_AND_BOUNDS` | 06-21 | host concurrency | Concurrent duplicate join and 4,096-record/64-MiB/16-MiB boundary fill | Live duplicate joins once; full journal refuses new mutation without eviction/effect |
| `RECOVERY_ALL_INTENT_REPLY_CUTS` | 06-21 | crash injection | Cuts before intent, after intent, after effect, after reply, and before response | Cuts before intent, after intent, after effect, after reply, and before response reconcile without duplicate apply |
| `RECONCILE_NOT_APPLIED_APPLIED_RETRY_LATER` | 06-21 | backend contract suite | Backend doubles returning NotApplied, Applied terminal/short/session effects, RetryLater, and unsupported | Terminal errors/short outcomes/session effects persist; RetryLater fences; unsupported backend refuses |
| `COMPOUND_WHOLE_ADMISSION` | 06-21 | host export suite | Quota refusal before clunk_current/effects and non-quota prefix error injection | Preflight precedes clunk_current/effects; status 122 has zero prefix; non-quota prefix behavior is unchanged |
| `BURST_FORWARD_SAME_ID_RECOVERY` | 06-21 | crash/rebind suite | Crash/rebind after remote write/sync/watermark and id-less record recovery | Same-ID drain/retry, server-cursor resume, id-less quarantine, no sync-only uncertainty clearing |
| `CERTIFIED_LIVE_SWAP_VALID` | 06-22 | two serving nodes + service/live guest | Move writable FIDs/formats/offsets/streams/leases/quota/replay once with source fencing | Writable FIDs/formats/offsets/streams/leases/quota/replay move once with old-source fencing |
| `CERTIFIED_LIVE_SWAP_NEGATIVE_CRL_TICKET` | 06-22 | host + live guest | Unticketed, stale, wrong-node/principal, revoked, active, and ambiguous batch injection | Unticketed/stale/wrong-node/principal/revoked/active/ambiguous batches have no effect |
| `CERTIFIED_LIVE_SWAP_RETRY_ABORT` | 06-22 | crash-injection migration | Crash/retry during prepare/commit/abort and abort rollback/thaw | Prepare/commit/abort retries return stored result; abort rolls back/thaws without destination owner |
| `MULTIPATH_ROUND_ROBIN_AFFINITY_FAILOVER` | 06-23 | host + certified live guest | Route failure/degradation during independent BulkPage and stream-affinity work | Independent BulkPage round-robins; healthy affinity sticks; failover preserves inner bytes |
| `MULTIPATH_METADATA_CONTROL_SINGLE_PATH` | 06-23 | host + live guest | Metadata/Control route change and TCP multipath/outstanding-frame attempts | Metadata/Control never migrate; no TCP multipath or multiple outstanding stream frames |
| `INTEGRATED_THREE_REPLICA_TWO_SERVER_CLIENT` | 06-24 | three replicas + two serving nodes + one client | Leader kill/partition, two-replica loss, isolation, stale checkpoint, snapshot recovery, and offline replacement | Leader kill/partition, two-replica loss, isolation, stale checkpoint, snapshot recovery, and offline replacement meet all contracts |
| `REGRESSION_FULL_HOST_AND_BUILDS` | 06-24 | host + both kernel architectures | Run affected host suites and both architecture builds twice and record skipped live venues | All affected host suites and both builds pass twice; skipped live venues are explicit |

**Evidence status (2026-12-31 / 2027-01-01; see `06-24-EVIDENCE.md`).** Host/model rows are executed by the affected host suites and the new `port/tests/domstate_integration.rs` and `domstate/tests/multinode.rs` targets. Recorded QEMU venues cover the aarch64 four-guest `boot-r9-domstate-a64`, the six-guest two-serving-node `boot-r9-domstate-quota-a64`, the aarch64 forced-cut `boot-r9-durability-powerfail-a64`, the x86_64/x64 KVM counterparts for durability/domstate/quota/multipath where recorded, and certified multipath. The integrated three-replica/two-serving-node live driver is recorded **SKIPPED** with its reason at `06-24-EVIDENCE.md`; live certified `LIVE_SWAP` migration through `migd` is **not claimed**; physical, minimega, and external-network venues are **not claimed**. No skipped venue is promoted to a pass by this table.

## 14. Related contracts

- [RBAC and quotas](rbac-and-quotas.md) — domain allowance, local spending, FID headroom/open-FID count, anonymous children, congestion enforcement, and crash liability.
- [9P2000.aead protocol](../protocols/9p2000-aead.md) — `EXT_OPERATION_ID`, `FEAT_OPERATION_ID`, classifier, fingerprints, compound status 122, replay, reconciliation, certified LIVE_SWAP, and multipath.
- [Live process migration](../architecture/live-process-migration.md) — destination `migd` ticketed migration, source fencing, and no unrelated lease revokes.
- [Security architecture](../architecture/security.md) — node credentials, fresh CRL/publication checks, operation IDs, multipath, and ticket requirements.
- [Service discovery](../r9-mesh-service-discovery.md) — `domstate` resource class/instance, endpoints only, persisted endpoints, and independent Raft health.
- [Identity and credential formats](identity-and-credential-formats.md) — pinned domain authority `(domain, issuer_id, kid)` and strict Ed25519.
- [Contract vectors](../protocols/fixtures/d17-d31-contract-v1.json) — golden records, tamper cases, constants, and supersession markers.

## 15. Core implementation map (plan 06-18)

> **Implementation status (2027-01-01):** the pure consensus core landed in the standalone crate `sys/src/libstd_r9/examples/domstate` under plan `06-18`; it is `#![forbid(unsafe_code)]` and is never a member of the root kernel workspace. Plan `06-19` adds the canonical records/client (`sys/src/lib/r9-domstate`), the deterministic service state machine and API/auth model, and native `serve`/`client-step`/`fixture` gate entrypoints (`src/live.rs`, `src/wire.rs`). The aarch64 HVF four-guest gate (`boot-r9-domstate-a64`) passed twice; the x86_64 q35 four-guest gate (`boot-r9-domstate-x64`) passed twice on the recorded owner x86_64 KVM venue (`06-X64-KVM-HANDOFF.md`). Plans `06-20`..`06-23` add the serving-node quota/congestion integration, operation journal/whole-compound status 122, ticketed certified `LIVE_SWAP` transaction and the certified multipath offer/route wiring, with evidence boundaries recorded in `06-24-EVIDENCE.md`. This section records the implementation map and evidence boundary only; the frozen record bytes and rules above are unchanged. `DIST-17`..`DIST-21` disposition is recorded at `06-24-SUMMARY.md`; `DIST-20` remains open because the live certified migration venue is not claimed.

- **`codec.rs`** — bounded little-endian helpers, BLAKE3 domain-separated hashing, and the 186-byte `R9DSHARD\0` codec with exact length, reserved/boolean, term/index, snapshot consistency, and trailing-digest validation.
- **`membership.rs`** — 276-byte `R9DSMBR\0` codec, canonical sorted three-voter/endpoint validation, `Endpoint`, `StaticConfig`, `SignedBootstrapPermit`, and pinned `(domain, issuer_id, kid)` strict Ed25519 verification; no runtime membership mutation API exists.
- **`log.rs`** — 109+payload `R9DSLOG\0` codec, hash-chained entry construction, 4 MiB payload bound, NoOp/Command field rules, and contiguous hash-chain validation.
- **`snapshot.rs`** — 232+state+live `R9DSSNP\0` codec, 16 MiB/64 MiB payload bounds, reply-count/byte bounds, and state/live/snapshot digest validation.
- **`storage.rs`** — `ConsensusStore<D: DurableBlockDevice>` with safe `load_hard_state`, `persist_hard_state`, `persist_commit_index`, `persist_applied_index`, `append`, `truncate_uncommitted`, `write_snapshot`, `read_snapshot`, `compact_log`, and `recover`; `BootstrapMode::{InitialCluster,OfflineReplacement,OpenExisting}`; membership and hard/snapshot records are persisted with dual-slot barriers, missing/corrupt/wiped state refuses ordinary open, and covered-log compaction follows snapshot/hard-state barriers.
- **`transport.rs`** — explicit `Clock { monotonic_ns }` and `Transport` traits plus `RequestVote`, `RequestVoteReply`, `AppendEntries`, `AppendEntriesReply`, `InstallSnapshot`, `InstallSnapshotReply` messages carrying term, domain, cluster, config digest, sender NodeId/incarnation, and proof fields; transport authentication is a trait result.
- **`machine.rs`** — `StateMachine { apply, snapshot, restore }` boundary and the bounded `ReplyCache` (65,536 replies / 64 MiB) retained in snapshot live state so duplicate request IDs return stored replies without re-execution.
- **`raft.rs`** — `RaftNode<D, M>` with follower/candidate/leader roles, durable term/vote barrier before votes, 300–600 ms deterministic seeded election timeouts, 50 ms heartbeats, one vote per term, log matching, leader completeness, current-term no-op before service, two-of-three quorum commit, commit-index barrier before deterministic in-order apply, `NotLeader`/`NoQuorum`, authoritative read gate, authenticated snapshot install with atomic restore and live-reply retention, and compaction at 1,024 new entries or 1 MiB payload.
- **Tests and evidence** — standalone integration targets `tests/raft_core.rs` (14 tests: golden membership/hard-state/log/snapshot and tamper matrix, dynamic membership/wiped-voter refusal, election safety, split-vote recovery, log matching, leader completeness, current-term no-op gate, quorum commit/apply, no-quorum/stale-leader fencing, log/snapshot follower catch-up with live replies, authenticated/config-bound snapshot transfer, offline replacement), `tests/raft_durability.rs` (4 tests: durable append acknowledgement barrier, durable vote/restart double-vote refusal, commit-cut recovery at every flush point, snapshot/compaction barrier cuts), and `tests/raft_deterministic.rs` (4 tests: 256 seeds × 2,000 scheduler steps with partition/delay/loss/duplication/reorder/restart faults checking single leader per term, no divergent/truncated committed prefix, current-term no-op precedence, in-order at-most-once application and healed convergence; plus quorum/no-quorum, one-replica-loss/leader-kill, and pending-no-op/command leader-kill models).
- **06-19 live gate entrypoints** — `live.rs` provides signed static fixture provisioning, a file-backed durable block device, canonical Noise IK credential/CRL authentication over framed TCP, the `serve` daemon and `client-step` driver; `wire.rs` is the bounded Raft network message codec. `nix/gates/domstate-a64.sh` boots three replica guests + one client guest and proves quorum, follower redirect, one-replica loss, snapshot catch-up, no-quorum refusal, retry after leader change, detached adoption gating, and migration retry; the x86_64 counterpart uses the same driver over the q35 ISO and passed twice on the recorded owner KVM venue (`06-X64-KVM-HANDOFF.md`).
- **Explicit non-goals** — this core has no production discovery beacon wiring, dynamic membership, or Byzantine tolerance; the ticketed `LIVE_SWAP` transaction is implemented at the service/export/migd-engine layer but has no recorded live certified migration pass. Host/model evidence is never extended to physical hardware, minimega, or an unrun live venue.
