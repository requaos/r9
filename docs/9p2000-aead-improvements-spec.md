# 9P2000.aead Resilience Improvements — Locked Specification

**Status:** LOCKED for phased implementation  
**Locked:** 2026-12-23  
**Decision history:** §11; the original proposal and review drafts were superseded and removed after reconciliation  
**Implementation plan:** `9p2000-aead-improvements-implementation-plan.md`

This document is the binding target specification for the reliability, multipath, RAS, pager-integrity, burst-buffer, checkpoint, and NUMA work. It does not assert that these features already exist. Each protocol amendment lands in `.planning/rfc-9p2000-aead.md` with the implementation phase named in the implementation plan. Changing a locked wire layout, compatibility rule, durability guarantee, or recovery rule requires a new dated owner-approved revision.

The key words MUST, MUST NOT, SHOULD, and MAY are normative. “Current code” refers to the implementation before this program; “target” refers to the behavior delivered by the named landing phase.

## 1. Scope and invariants

The program MUST preserve:

- The 28-byte `AeadHeader`, two-stage keyed-BLAKE3 authentication, per-direction/lane/generation keys, and RFC 8439 nonce construction.
- Exact-length wire bodies and the `1 + 64 * logical_page_index` ChaCha20 page-counter layout.
- The closed syscall table, `no_std` kernel boundaries, existing per-module unsafe policy, and the q35 boot-to-rio golden invariant.
- Legacy behavior when no new feature is negotiated.
- Separation between transport acknowledgement, VFS acceptance, authoritative publication, and durable storage completion.

Initial scope excludes:

- Reliable-ordered TCP multipath.
- Metadata multipath.
- Multiple outstanding data frames within one stream/RPC in the initial multipath implementation.
- Same-stream multi-route striping and its future reorder buffer.
- Sparse-zero or LZ4 pager materialization and their digest handling.
- Live-migration sealed-frame integrity changes.
- Single-shared-file reconstruction without a separately designed manifest.
- NIC-DMA NUMA placement in the initial NUMA phase.

## 2. Feature negotiation

### 2.1 Version-frame encoding

`Tversion` and `Rversion` retain their existing fields and add optional tails:

```text
Tversion: msize[4] version[string] [feature_mask_le[4]]
Rversion: msize[4] version[string] [server_epoch_le[2] [feature_mask_le[4]]]
```

The accepted trailing lengths after `version[string]` are:

| Message | Legacy/current | Feature-aware |
|---|---:|---:|
| `Tversion` | 0 | 4 |
| `Rversion` | 0 or 2 | 6 |

A missing mask means zero. The server returns `client_mask & server_mask & dependency_closure(client_mask & server_mask)`. The negotiated mask MUST be a subset of the client offer.

Feature bits are:

| Bit | Name | Meaning |
|---:|---|---|
| 0 | `FEAT_DATAGRAM_WINDOW` | Datagram sliding-window Metadata/BulkPage semantics |
| 1 | `FEAT_SACK_NACK` | Reliable BulkPage ACK/NACK and retransmission |
| 2 | `FEAT_MULTIPATH` | BulkPage route affinity and same-session failover |
| 3 | `FEAT_RAS_CALLBACKS` | `Tfault_event` / `Rfault_ack` subscriptions |
| 4 | `FEAT_PAGE_MANIFEST` | Authority-bound per-response page digest manifests |
| 5 | `FEAT_BURST_FENCED_WRITES` | Generation-fenced burst writes and durable `Tsync` |

Dependencies are normative:

```text
FEAT_SACK_NACK => FEAT_DATAGRAM_WINDOW
FEAT_MULTIPATH => FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK
```

The dependency closure clears a dependent bit when its prerequisites are absent. Unknown bits are ignored through intersection and MUST NOT be enabled by either peer.

A new server receiving a legacy `Tversion` treats the offer as zero. A new client receiving a legacy `Rversion` treats the negotiated mask as zero. Because an old server can reject the new `Tversion` tail, a new client MAY reconnect once without the tail and continue with all features disabled. Mount policy MUST be able to require selected features so a downgrade cannot silently disable a required guarantee.

The complete version frames, including optional tails, MUST be absorbed into the authenticated handshake transcript. A peer MUST NOT emit a feature-specific opcode or TLV unless the corresponding feature was negotiated.

### 2.2 Opcode assignments

| Request | Value | Response | Value | Lane | Tag rule |
|---|---:|---|---:|---|---|
| `Tfault_event` | 140 | `Rfault_ack` | 141 | Control | Server callback tag `0x8000..=0xFFFE`, same tag in acknowledgement |
| `Tack` | 142 | `Rack` | 143 | Metadata | `NOTAG`, feature-gated transport-only exception |
| `Tsync` | 144 | `Rsync` | 145 | Metadata | Ordinary client request tag and matching response tag |

`Tack/Rack` extend the permitted `NOTAG` uses only when `FEAT_SACK_NACK` was negotiated. Their `FidHandle` is all zero. Other existing tag rules are unchanged.

### 2.3 New extension records

| Bit | Constant | Zone | Value length | Landing phase |
|---:|---|---|---:|---|
| 7 | `EXT_LEASE_FENCE` | Mandatory | 12 | Phase 5A |
| 8 | `EXT_SACK_NACK` | Advisory | 24 | Phase 1 |
| 9 | `EXT_PAGE_MANIFEST` | Advisory | `32 + 36*N` | Phase 4A |

There is no `EXT_FAULT_EVENT` record. RAS uses the dedicated authenticated callback body in §6. Bit 9 is reserved for the page manifest rather than RAS.

Every new TLV MUST be included in encoded-length and `msize`/`wire::data_capacity` accounting. Unknown mandatory bit 7 fails closed on older peers; unknown advisory bits 8 and 9 are structurally validated and skipped as specified by the existing RFC.

## 3. Reliable BulkPage transport

### 3.1 Identity and acknowledgement meaning

ACK/NACK and retransmission state is keyed by:

```text
(session, direction, generation, MeshLane::BulkPage, seq_nonce)
```

`stream_id` is used only for stream cursor accounting and MUST NOT substitute for this identity. `direction` identifies the acknowledged BulkPage data direction, opposite a standalone ACK frame’s Metadata send direction. Generation is implicit in the authenticated frame; old-generation information cannot be applied to a new generation.

A transport ACK means only that the receiver authenticated and accepted the frame into its transport receive state. It MUST NOT by itself advance a VFS commit cursor, establish remote durability, or prove pager reconstruction.

Every BulkPage frame, including a zero-payload credit/control frame, participates in ACK tracking. `Tack/Rack` frames on Metadata are never themselves ACKed.

### 3.2 `EXT_SACK_NACK`

The 24-byte value is:

```text
0..8    cum_ack_seq_le
8..16   sack_bitmap_le
16..24  nack_seq_le
```

`cum_ack_seq == u64::MAX` means no contiguous frame has been acknowledged. `nack_seq_le == u64::MAX` means no NACK is asserted. `SeqNonce = u64::MAX` remains invalid on ordinary frames.

Define:

```text
ack_floor = 0                    when cum_ack_seq == u64::MAX
            cum_ack_seq + 1      otherwise
```

SACK bit `k`, for `0 <= k < 64`, represents `ack_floor + k`. Arithmetic is checked. Bits that overflow or would represent `u64::MAX` are zero. After advancing the cumulative cursor as far as possible, bit 0 is clear.

Cumulative retirement runs only when `cum_ack_seq != u64::MAX`; it retires all retained sequences `<= cum_ack_seq`. SACK retirement uses `ack_floor` in both sentinel and ordinary cases. Retired frames and their storage are released immediately. ACK processing is monotonic: stale or regressive information cannot move state backward or unretire a frame.

### 3.3 Send-window and memory backpressure

Before assigning candidate sequence `next_seq`, the sender MUST satisfy:

```text
next_seq >= ack_floor
next_seq - ack_floor < 48
```

The sender also enforces a configurable `MAX_RETAINED_BYTES` ceiling for each session direction. The initial default is 512 KiB, and the configured value MUST NOT exceed `48 * 32 KiB`. Exhaustion of either budget applies backpressure; it MUST NOT cause sequence-window bypass or unbounded allocation.

### 3.4 Exact-byte retention and retransmission

The sender retains the exact sealed inner packet: `AeadHeader`, TLVs, Header MAC, ciphertext when present, and Payload MAC when present. Retransmission MUST replay those bytes verbatim. It MUST NOT re-seal modified plaintext or refreshed TLVs under the same key and sequence nonce.

A retransmission MAY receive a new outer `MeshRouteHeader`; the outer shim is not part of the retained inner packet. Cumulative and selective ACKs release retained storage. NACK retransmission is immediate when the referenced frame is still retained and belongs to the active generation.

The initial timer profile is:

| Parameter | Initial value |
|---|---:|
| ACK delay | 5 ms, configurable within 1–10 ms |
| Initial RTO | 100 ms |
| Minimum RTO | 20 ms |
| Maximum base RTO | 800 ms |
| Backoff ceiling | 8 times the current base RTO |
| Per-sequence NACK cooldown | 20 ms |
| `REKEY_DRAIN_TIMEOUT` | 5 seconds |

RTT measurement and RTO updates use a monotonic clock. Retransmission uses truncated exponential backoff without exceeding the configured ceiling.

### 3.5 NACK generation and duplicate delivery

A receiver emits a NACK only after Stage 1 Header MAC verification succeeds and Stage 2 Payload MAC verification fails. This resists off-path forgery; it does not prevent on-path replay-with-corruption.

Receivers MUST:

- Deduplicate NACKs by the full identity in §3.1.
- Apply per-sequence cooldown and aggregate rate limiting.
- Suppress NACKs for sequences already covered by cumulative or selective acknowledgement.
- Avoid allocating unbounded NACK-history state.

A duplicate valid BulkPage frame refreshes or schedules an ACK but MUST NOT be redispatched to the VFS, stream engine, pager, or application.

### 3.6 Standalone and piggybacked ACKs

`Tack/Rack` carry an empty body, `HAS_PAYLOAD = 0`, all-zero `FidHandle`, `NOTAG`, and `EXT_SACK_NACK`. They use Metadata’s independent datagram replay sequence and are never retransmitted as reliable BulkPage data.

Standalone ACKs are timer-driven and coalesced. They are emitted only when no recent reverse BulkPage frame piggybacked equivalent or newer ACK state. A NACK-bearing `Tack/Rack` is emitted immediately rather than waiting for the ACK-delay timer, subject to the NACK cooldown and rate limits. Loss is tolerated because later ACKs refresh state and retransmission timers remain the fallback.

### 3.7 Rekey drain and cancellation

Let `g` be the active generation and `g+1` the candidate generation. Rekey draining is per send direction and covers both client-to-server and server-to-client BulkPage traffic. Before an endpoint emits its own `Trekey(MARKER)` or `Rrekey(MARKER)`, it pauses new BulkPage sends in that direction and waits up to `REKEY_DRAIN_TIMEOUT` for all retained generation-`g` frames in that direction to retire. A direction that has already cut over to `g+1` does not resume `g` while the opposite direction completes its own drain.

If draining fails before either direction has cut over, the detecting endpoint MUST cancel the pending session-wide rekey by sending `Trekey(REKEY_CANCEL)` or `Rrekey(REKEY_CANCEL)`, matching its own control-message direction. Cancellation is valid only when neither endpoint has sent or accepted a MARKER for `g+1` and both directions remain below their hard sequence ceilings. Only then do both peers discard candidate `g+1` and resume `g`. Unacknowledged application data MUST NOT be silently abandoned.

`REKEY_CANCEL = 3` uses the existing `Trekey` or `Rrekey` body with `generation_le = g+1` identifying the cancelled candidate and `confirm[32] = 0`. If either direction has already cut over, if either hard sequence ceiling prevents resumption, or if MARKER and CANCEL cross, the session MUST fail closed and tear down rather than resume `g`. A MARKER received for an already-cancelled candidate is likewise invalid and fails closed. After any MARKER, cancellation is invalid and existing fail-closed cutover rules apply.

## 4. BulkPage multipath

Multipath requires `FEAT_MULTIPATH` and its dependencies. The initial implementation is BulkPage-only and uses a fixed-capacity table of at most four routes per authenticated `MeshPeer`, shared by client and server transport paths.

`MeshRouteHeader.path_epoch_le` is exclusively the truncated rekey generation. Route health and failover use a separate local `route_epoch`; endpoint movement MUST NOT increment `path_epoch_le`. The outer route header remains an untrusted routing hint. An endpoint is admitted or rebound only after full inner-packet authentication and existing peer/source validation.

The initial scheduler MUST provide:

- Route affinity per independent `stream_id` or RPC tag, never per-frame round-robin within a stream.
- At most one unacknowledged data frame per stream/RPC, including during failover.
- Round-robin selection of a healthy route when a new stream/RPC acquires affinity.
- Exact-inner-packet retransmission on a healthy alternate route after degradation.
- Global sequence-distance and retained-byte backpressure across all routes.
- Bounded route-health, RTT, timeout, and failure counters.

Latency-weighted scheduling is optional follow-up work and requires measurements showing benefit. Metadata multipath, TCP multipath, asynchronous pager prefetch, and multiple outstanding frames per stream are separate future features.

## 5. Page integrity manifests

### 5.1 Trust and activation

Fault-time verification requires `FEAT_PAGE_MANIFEST` and an authority-authenticated manifest matching the response’s `(authority_id, qid_path, qid_vers)`. `Immutable` volatility alone does not establish content addressing or authorize verification.

A mount requiring manifest integrity MUST NOT lazily stage an unmanifested page. It MAY use the ordinary authenticated byte path, which does not retain ciphertext for later fault-time decryption. Initial refetch uses the authoritative server; neighboring-cache recovery is future work.

### 5.2 `EXT_PAGE_MANIFEST` layout

The advisory record travels on page-eligible `Rread` or `Rstream` responses. Its value has a 32-byte header followed by `N` 36-byte entries, with `1 <= N <= 8`:

```text
Header:
 0      version = 1
 1      flags = 0
 2..6   authority_id_le
 6..14  qid_path_le
14..18  qid_vers_le
18..26  first_page_index_le
26..28  page_count_le = N
28..30  reserved = 0
30..32  header_len_le = 32

Entry i, at 32 + 36*i:
 0..4   valid_len_le             // 1..=4096
 4..36  page_blake3[32]
```

Entries describe contiguous logical pages beginning at `first_page_index`, and the identity and indices MUST match the request and authenticated handle/capability. A short response is manifest-eligible only when its `valid_len` is authoritative for that object page; a transient short read MUST NOT be staged as though its suffix were authoritative zeroes. For entry `i`:

```text
page_blake3[i] = BLAKE3(plaintext[..valid_len] || zeroes[valid_len..4096])
```

The digest therefore covers the exact 4 KiB representation committed to userspace, including a short page’s canonical zero suffix. Partial writes are excluded. Sparse-zero and LZ4 representations remain outside this phase.

### 5.3 Ticket sidecar and verification

The expected digest and recovery metadata are stored in a seqlock/atomic sidecar updated consistently with `SealedPageTicket` publication, restaging, and clearing. Recovery metadata includes:

```text
(mount/channel recovery handle, file_offset, valid_len,
 expected_identity, retry_count)
```

`SessionPageMaterializer` decrypts the valid prefix, zeroes the suffix, computes BLAKE3 over the complete 4 KiB scratch page, compares it in constant time, and calls `commit_dual_path_and_scrub` only on success. Every mismatch scrubs the scratch page, quarantines the ticket/PFN, and returns `MemoryIntegrityMismatch` without committing a mapping.

A corrupted ticket MUST NOT be retried unchanged. Recovery runs outside trap context in a process or kernel worker, with bounded retries and explicit park/wake-or-fail behavior for the faulting process. A successful clean restage resets `retry_count`. A mismatch during retiring-generation drain fails closed with complete slot/key cleanup and no in-drain network refetch.

## 6. RAS callbacks and binary telemetry

### 6.1 `Tfault_event` body

`Tfault_event` uses Control, a server callback tag, all-zero `FidHandle`, and this 60-byte encrypted body:

```text
 0..2   event_kind_le
 2      severity
 3      reserved = 0
 4..8   affected_id_le
 8..24  source_node_id[16]
24..32  event_seq_le
32..40  timestamp_ns_le
40..48  eta_ns_le
48..52  pid_le
52..60  proc_gen_le
```

Event kinds are `1 = link/NIC degraded`, `2 = correctable-memory threshold`, `3 = thermal/power throttle`, `4 = task migration`, and `5 = sticky writeback error`. Severities are `0 = info`, `1 = warning`, `2 = critical`, and `3 = fatal`; other values are invalid.

`source_node_id` MUST match the authenticated peer. `event_seq` is monotonic within a source boot and RAS subscription epoch. `timestamp_ns` is the sender’s informational Unix-epoch wall-clock value, or zero when unavailable. `eta_ns` is a relative nanosecond estimate from event emission, or `u64::MAX` when absent. `pid == u32::MAX` means non-process-specific and requires `proc_gen = 0`.

`Rfault_ack` uses the same callback tag and carries:

```text
0..8   event_seq_le
8      status               // 0 accepted (including duplicate), 1 invalid, 2 stale
```

Clients deduplicate by `(subscription_epoch, source_node_id, event_seq)`. A duplicate is acknowledged without re-enqueueing. RAS events never enter lease-broker state.

### 6.2 Delivery and event ring

Negotiating `FEAT_RAS_CALLBACKS` establishes a session-wide subscription to all event kinds; there is no per-kind wire subscription in the initial phase. A client that does not want RAS delivery leaves the feature bit clear.

Callback tags are allocated per session with explicit `pending_kind = LeaseRevoke | RasEvent` tracking. Acknowledgements are matched by tag and kind; lease acknowledgements additionally validate QID and generation. Concurrent Control producers use one ordered seal/write queue.

A real asynchronous callback pump services idle clients; polling only before another RPC is insufficient.

Each client has a bounded event ring. On overflow it discards the oldest info/warning event. If none exists, an incoming info/warning event is discarded; for an incoming critical/fatal event, the oldest event is discarded. Every discard increments an overflow counter that persists for the subscription lifetime and is not reset by reads. Duplicate events do not consume ring capacity.

`/dev/ras/events` returns fixed 60-byte records using explicit little-endian codecs; partial records are rejected. `/dev/ras/overflow` returns an 8-byte little-endian overflow count. ASCII views remain available by default. Binary `/proc/<pid>/status` and other producers reuse Phase 19 `OBIN-01` open-time negotiation, per-open format state, versioned bounds-checked codecs, and unchanged ASCII defaults.

## 7. Lease fencing, durable sync, and burst buffering

### 7.1 Durability tiers

The four states are distinct:

1. **Transport ACK:** the peer authenticated transport receipt.
2. **Remote Write Completion:** the server/VFS accepted a write.
3. **Authoritative Commit:** the server published the write as current.
4. **Durable Commit:** the server completed the required archival-storage flush.

No lower tier implies a higher tier.

### 7.2 `EXT_LEASE_FENCE`

Every burst-drained `Twrite` or `Tstream` batch carries mandatory bit 7 with:

```text
0..4   client_id_le
4..12  lease_generation_le
```

The server binds `client_id` to the authenticated pooled-client context rather than trusting an arbitrary asserted identity. It rejects a generation below current with `Estale`/`Eperm`, a generation above current as invalid, and a mismatched client/generation owner with `Eperm`. Older peers fail closed on unknown mandatory bit 7.

### 7.3 `Tsync/Rsync`

`Tsync` is a whole-FID Metadata operation with body `lease_generation_le[8]`. The client first drains all dirty journal ranges for that FID and generation. The server validates ownership and calls `ExportVfs::sync`; successful `Rsync` means Durable Commit. Failure returns `Rerror` and leaves the client’s sticky writeback error set.

A dirty close performs the same barrier before the client emits `Tclunk`. On barrier failure the client does not emit `Tclunk`, retains the local handle and journal, and reports the sticky error. A lease-revoke barrier requires drain plus successful `Tsync` before `Rlease_ack`. If the five-second revoke window expires, the client MUST NOT acknowledge success; the server fences the stale generation.

### 7.4 Persistent local journal

Under `MNT_BURST_BUFFER` and a valid ExclusiveWrite lease, locally synthesized `Rwrite` success means the write is committed in the node’s persistent block-level journal. It does not mean remote completion.

The journal directly uses the block-device layer and MUST provide:

- Atomic commit records and explicit device-flush/FUA semantics.
- Dirty byte-range ordering and overlap resolution.
- Bounded capacity and application backpressure.
- Idempotent crash scanning and replay/quarantine decisions.
- Generation and client identity for every record.
- Reclamation only after Durable Commit.

Background drain preserves overlapping-write order and prioritizes revocation barriers. A remote failure marks the local inode/journal with a sticky error surfaced by `Tsync`, the dirty-close operation, and RAS kind-5 telemetry. A failed dirty-close barrier produces no wire `Tclunk`.

After fencing or offline lease loss, un-drained ranges are quarantined. They MUST NOT be silently discarded or blindly replayed over a newer writer. Recovery exposes the ranges, identity, generation, and error to a privileged recovery interface; replay requires explicit proof that the generation is still authoritative.

## 8. Checkpoint sharding and forwarding

Initial sharding is rank-private only. A checkpoint mount identifies `(run_id, rank, layer_count)` and selects one layer using BLAKE3 over a domain-separated encoding of those values. Segment names include run and rank so independent layers never need same-name file merging.

Creation uses `Tcompound(Walk -> Create)`, followed by `Tstream` or `Twrite` on the returned handle. It does not combine Create and Write in one compound. Directory listings MAY merge existing union members; ordinary file I/O remains on the selected rank layer. A degraded selected layer returns an error rather than silently moving a rank’s active output elsewhere.

Single-shared-file reconstruction requires a future manifest mapping logical byte ranges to shard targets and offsets. It is not implied by union hashing or Roaring name filters.

I/O forwarding is a separate post-burst workstream. A forwarding proxy MUST preserve per-principal capability isolation, overlapping-write order, bounded queues, and the durability tiers. `Tsync` drains the proxy queue and completes only after upstream Durable Commit. Proxy failure produces sticky errors rather than false success.

## 9. NUMA allocation

NUMA is a local optimization and has no wire-negotiation bit.

Initial implementation MUST:

- Discover x86_64 SRAT/SLIT and aarch64 device-tree proximity domains, with domain 0 fallback.
- Map PFN ranges and CPUs to domains in architecture code.
- Put domain-aware clean/dirty allocation pools in `port::palloc`, preserving global active/managed/pin accounting.
- Provide local-first allocation with remote fallback; NUMA MUST NOT create artificial OOM or change correctness.
- Prevent 2 MiB superpages from spanning domains and preserve zeroing, high-water refill, eviction, and lock-rank rules.
- Apply fault-local placement to out-of-place materialization.
- Leave in-place pages at their staging placement and exclude them from the fault-local guarantee.
- Keep NIC-DMA placement and expected-consumer in-place staging as future work.

`AeadBackingTable` remains a generic ticket store, not a physical-frame allocator. Simulated allocator tests live primarily in `port`, with architecture integration tests where firmware topology is available.

## 10. Compatibility and verification invariants

- All feature masks default to zero; legacy peers see no new opcodes or TLVs.
- New mandatory/advisory parsing is implemented in kernel and applicable userland codecs. `r9-9p` already skips unknown advisory records; `r9term-proto` must be corrected to do so.
- Every new test target is explicitly registered in `xtask/src/test9p.rs`; any test intended for `cargo xtask gate --full` is also explicitly wired into `xtask/src/gate.rs` or a registered full-tier Nix app.
- Each phase lands with RED pins, implementation, two GREEN verification passes, its RFC amendment, threat-model updates, and rollback/feature-disable evidence.
- No RFC section is rewritten to claim an unimplemented feature is current. The implementation plan’s traceability matrix controls each landing.

## 11. Decision history

This section is the authoritative record of how the locked design was reached. The original `9p2000-aead-improvements-plan.md` and `9p2000-aead-review-resolution.md` drafts were removed after reconciliation because their superseded names, assumptions, and unresolved alternatives could be mistaken for implementation guidance.

### 11.1 Initial proposal and code-grounded review

The initial proposal grouped five improvements: multipath striping, ACK/NACK reliability, RAS callbacks, burst buffering and checkpoint sharding, and pager/NUMA improvements. Review against the repository established that these were separate programs rather than one patch series.

Important implementation facts that shaped the final design were:

- The actual types/modules are `Session`, `SessionPageMaterializer`, `UnionTable`, `port::palloc`, and `port/src/chan/tlv.rs`, not the names used in the early drafts.
- Datagram sliding-window behavior was opt-in, `MeshPeer` held one endpoint, and existing rebind performed fresh negotiation rather than same-session route failover.
- Client streams were synchronous and `StreamEngine` required exact committed offsets, so replay reordering did not provide stream reassembly.
- Ingress collapsed distinct failures, adapters discarded extensions, and callbacks ran only before ordinary RPCs.
- Writes completed synchronously, exclusive grants/revocation were incomplete, revocation did not flush dirty data, and no durable VFS barrier existed.
- `StatelessCap.qid_path` was only 64 bits, `Immutable` did not prove content addressing, and Venti scores did not describe individual 4 KiB pager pages.
- `AeadBackingTable` stored tickets rather than allocating frames; no firmware NUMA memory-affinity map existed.

### 11.2 Principal resolutions

| Early assumption or open question | Locked outcome |
|---|---|
| Route degradation changes outer `path_epoch_le` | `path_epoch_le` remains rekey-only; route health uses local route state |
| A count of 48 outstanding frames guarantees replay safety | Use checked `ack_floor` sequence-distance and retained-byte backpressure |
| Header-verified NACKs are spoof-proof | Resist off-path forgery, with deduplication/cooldowns for on-path replay |
| Advisory TLVs alone negotiate support | Use explicit intersected `Tversion/Rversion` feature masks with legacy fallback |
| ACKed frames reset timers | Cumulative/SACKed frames retire and release storage |
| Retransmission can re-seal plaintext | Replay the exact sealed inner packet; only the outer route shim may change |
| Standalone ACKs can share BulkPage sequence space | Use dedicated `Tack/Rack` on Metadata to avoid ACK holes and loops |
| Initial multipath includes Metadata and frames within a stream | BulkPage only, per-stream/RPC affinity, one outstanding data frame per stream |
| RAS can reuse lease callbacks | Dedicated `Tfault_event/Rfault_ack`, typed correlation, and no lease-state mutation |
| `qid_path` supplies a page digest | Authority-bound `EXT_PAGE_MANIFEST` entries over the exact committed page |
| `Tflush` provides durability | Dedicated `Tsync/Rsync` and `ExportVfs::sync` define Durable Commit |
| Failed dirty close emits `Tclunk` | No wire `Tclunk`; retain the local handle and journal |
| `Walk -> Create -> Write` is one compound | `Walk -> Create`, then separate `Tstream/Twrite` |
| Union hashing reconstructs a shared file | Initial mode is rank-private only; shared-file manifests remain future work |
| NUMA belongs in ticket/`ds` free lists | Firmware topology and domain-aware `port::palloc`, with remote fallback |

### 11.3 Review-driven safety refinements

The specification review added sentinel-safe SACK arithmetic, monotonic ACK processing, duplicate-valid-frame ACK refresh without body redispatch, explicit `msize` accounting, and immediate NACK-bearing standalone ACKs.

Rekey review made draining bidirectional and cancellation session-wide. `REKEY_CANCEL` identifies candidate `g+1`, is valid only before any direction cuts over, and fails closed on MARKER/CANCEL crossing, post-cutover cancellation, or sequence-ceiling exhaustion. Old keys are never resumed after cutover.

Pager review restricted manifests to authoritative object-page lengths, required atomic sidecars and recovery coordinates, excluded migration and sparse/LZ4 paths, and made retiring-generation mismatch fail closed.

The independent plan checker also caught an initially over-specific RFC edit. The RFC now records only currently implemented lease fields; strict range validation remains P0 and generation/status validation remains P5A. Repository paths and the final dirty-close wording were normalized before the plan was accepted.

### 11.4 Authoritative artifacts

- Target contracts and locked decisions: this document.
- Task decomposition, dependencies, code touchpoints, RFC landing phases, and gates: `9p2000-aead-improvements-implementation-plan.md`.
- Current implemented protocol: `.planning/rfc-9p2000-aead.md`, amended only as each feature lands.
