# 9P2000.aead Resilience Improvements — Detailed Implementation Plan

**Status:** Implementation-ready planning baseline  
**Date:** 2026-12-23  
**Locked specification:** `9p2000-aead-improvements-spec.md`  
**Decision history:** §11 of the locked specification; the original proposal and review drafts were removed after reconciliation to prevent stale guidance

## 1. Execution rules

This plan is decomposed into phases P0–P6. Each phase is independently reviewable and lands behind negotiated feature bits or local mount/configuration policy. It is not a big-bang replacement of the existing transport.

Every phase MUST follow:

1. Commit failing host/integration pins that name the new contract.
2. Implement the smallest vertical slice that satisfies them.
3. Run the relevant suite twice from clean worktrees.
4. Land the matching RFC and threat-model amendment in the same phase.
5. Prove legacy/feature-disabled behavior and the q35 boot-to-rio invariant.
6. Review cumulative `port/src` diffs at the required owner stop. Add no new unsafe-holding module without owner approval.

Common verification commands are:

```sh
nix develop -c cargo xtask check
nix develop -c cargo xtask clippy
nix develop -c cargo xtask test
nix develop -c cargo xtask test-9p
nix develop -c cargo xtask test-user
```

`test-9p` runs its explicit targets with default and scalar crypto backends. New test files MUST be added to `xtask/src/test9p.rs` and its command-count tests. A pin intended for `cargo xtask gate --full` MUST additionally be wired into `xtask/src/gate.rs` or a registered full-tier Nix application. RFC Appendix A.2 text alone is not executable registration.

## 2. Dependency graph and rollout

```text
P0 Common foundations
 ├─> P1 Reliable BulkPage ─> P2 Multipath
 ├─> P3 RAS callbacks ─────┐
 ├─> P4B NUMA               │
 └─> P1 ─> P4A Pager        │
                           v
                  P5A Lease correctness
                           │
                           v
                  P5B Burst buffering
                    ┌──────┴──────┐
                    v             v
             P6A Rank shards   P6C Forwarding

P6B Shared-file reconstruction: future separately locked design.
```

P4B can proceed independently after P0. P3 and P4A can overlap P2 after their prerequisites land. P5 uses P1 for robust drain and P3 kind-5 telemetry. P6A uses P5 durability semantics when burst mode is enabled; basic rank-private sharding does not require P4A/P4B.

Rollout rules:

- P0 advertises no feature by default until its implementing phase is present.
- P1 enables `FEAT_DATAGRAM_WINDOW` and `FEAT_SACK_NACK` only by explicit mount/server policy initially.
- P2 enables `FEAT_MULTIPATH` only after P1 failover and replay tests pass.
- P3–P6 enable their feature/policy independently after their gates pass.
- A failed feature gate disables that feature; it does not weaken legacy transport or the golden boot invariant.

## 3. Current-state and RFC traceability

| Contract | Current state | Action and landing |
|---|---|---|
| Lease callback bodies | Encoder/decoder carry `num_blocks[4]` and `client_status[1]`; RFC omits them | Correct RFC §6.3.3 immediately; add strict range-length validation in P0 |
| `path_epoch_le` | RFC ties it to rekey; `MeshPeer` also increments it on endpoint movement | Change code/tests to rekey-only in P2; route movement uses local `route_epoch` |
| Datagram sliding window | Implemented but not the production default | Make configuration/negotiation explicit in P0/P1 |
| Advisory skipping | Kernel and `r9-9p` implement it; `r9term-proto` rejects types >= 8 | Fix `r9term-proto` in P0 |
| Stream reordering | Replay window authenticates reordering; `StreamEngine` requires exact committed offset | P2 permits only one outstanding frame per stream/RPC; full reorder remains future |
| Exclusive-write grants/revocation | Grants are not propagated usefully; exclusive-owner revocation is absent | P5A |
| General `EXT_OBINARY` producers | Marker exists; normal open-time negotiation is absent | P3, coordinated with roadmap Phase 19 `OBIN-01` |
| Pager digest metadata | No trusted per-page manifest or recovery coordinates | P4A |
| Sparse/LZ4 pager | Not implemented in `SessionPageMaterializer` | Leave unchanged; future landing feature |
| NUMA topology/pools | Global `port::palloc`; no firmware memory-affinity map | P4B |
| Parallel union walks/Roaring filters | Not fully implemented in live namespace resolution | Do not claim as current; separate existing/union feature work |
| Rank-private sharding | Creates select first eligible member; no rank route key | P6A |
| Shared-file reconstruction | No manifest or read assembly | P6B, separately locked later |
| I/O forwarding | No upstream `ExportVfs` client, aggregation queue, or sync barrier | P6C |

## 4. P0 — Common protocol foundations

**Goal:** Establish exact current wire documentation, feature negotiation, detailed ingress outcomes, extension preservation, asynchronous callback infrastructure, and timer/configuration primitives without enabling the new features.

**Dependencies:** None.

### Tasks

| ID | Work | Primary code and tests |
|---|---|---|
| P0.1 | Pin exact lease callback bodies. Reject `block_ranges.len() != num_blocks * 8` with checked arithmetic and reject trailing/truncated ranges. Preserve valid existing frames. | `port/src/chan/msg.rs`, `port/src/lease.rs`, `port/tests/aead_wire.rs`, userland `sys/src/libstd_r9/examples/r9-9p/src/fcall.rs` |
| P0.2 | Implement the locked `Tversion/Rversion` optional feature-mask tails, legacy parsing, one legacy retry, intersection, dependency closure, and transcript absorption. | `port/src/devmnt.rs`, `port/src/exportfs.rs`, `port/src/aead_loop.rs`, `port/src/exportfs/segments.rs`, `sys/src/libstd_r9/examples/r9-9p/src/{fcall,serve}.rs`, `tools/r9term/crates/r9term-proto` |
| P0.3 | Add a single feature-mask type and mount/server policy API. Validate dependent bits and required-feature policy; default all bits to zero. | `port/src/chan.rs`, `port/src/devmnt.rs`, `port/src/exportfs.rs`, mount configuration paths |
| P0.4 | Replace collapsed ingress `Closed` handling with a detailed result carrying stage, generation, lane, sequence, duplicate status, and payload-MAC failure. Keep fail-closed behavior for callers that do not opt into lossy handling. | `port/src/chan/transport.rs`, `port/src/mesh_route.rs`, `port/src/aead_loop.rs`, `port/tests/aead_transport.rs` |
| P0.5 | Preserve authenticated extensions through sealed/local adapters instead of flattening them away. Add extension-aware callback and RPC demux boundaries. | `port/src/aead_loop.rs`, `port/src/devmnt.rs`, `port/src/exportfs.rs`, `sys/src/libstd_r9/examples/r9-9p/src/serve.rs` |
| P0.6 | Generalize per-session callback allocation with `pending_kind`, QID/generation validation for lease ACKs, and one ordered Control seal/write queue. | `port/src/lease.rs`, `port/src/exportfs.rs`, `port/src/devmnt.rs`, `port/src/mesh.rs` |
| P0.7 | Add an asynchronous callback pump that runs while applications are idle. Prove no deadlock with ordinary RPCs and no sequence/write reorder among concurrent producers. | `port/src/devmnt.rs`, `port/src/aead_loop.rs`, `port/src/kproc.rs`, architecture tick/poll hooks |
| P0.8 | Add monotonic timer support needed by ACK delay/RTO/revoke/rekey, including idle server driving. Make datagram mode explicit rather than relying on constructor defaults. | `port/src/chan/transport.rs`, `port/src/devmnt.rs`, `port/src/exportfs.rs`, architecture timer hooks |
| P0.9 | Correct `r9term-proto` unknown-advisory skipping. Keep `r9-9p`’s existing skip behavior and add a regression pin. Move tests off bit 9 as new known bits are introduced. | `tools/r9term/crates/r9term-proto/src/mux.rs`, `sys/src/libstd_r9/examples/r9-9p/src/tlv.rs`, `port/tests/aead_tlv.rs` |
| P0.10 | Update the threat model for on-path replay-with-corruption, downgrade negotiation, callback confusion, and asynchronous producer ordering. Establish the RFC status matrix. | `docs/threat-model.md`, this plan, `.planning/rfc-9p2000-aead.md` |
| P0.11 | At execution intake, register the program and requirement IDs in the roadmap without reusing completed phase numbers or rewriting current execution state. Map the local P0–P6 labels to the approved roadmap structure. | `.planning/ROADMAP.md`, `.planning/REQUIREMENTS.md`, `.planning/STATE.md` |

### P0 gates

- `aead_lease_callback_wire_exact_lengths`
- `aead_negotiate_feature_mask_intersection_and_legacy_fallback`
- `aead_negotiate_required_feature_downgrade_is_refused`
- `aead_transport_ingress_reports_stage_generation_lane_and_seq`
- `aead_control_callback_pump_services_idle_client_in_order`
- `aead_userland_unknown_advisory_records_skip_cleanly`

### P0 RFC landing

- Apply the current-state §6.3.3 lease-body correction with strict valid-length rules.
- Add the locked version-tail and feature-bit registry to §6.1 or a new §6.1.1; unsupported feature bits remain disabled.
- Leave opcodes 140–145 and their behavior out of the RFC until their implementing phases (P1, P3, and P5A).
- Record the P0 consolidation entry and gate pins in Appendix A.

**Exit:** Legacy mounts are unchanged, every advertised bit is zero unless its later feature is present, all P0 gates pass twice, and callback/ingress foundations have no behavior change for existing lease traffic beyond malformed-input rejection.

## 5. P1 — Reliable datagram BulkPage

**Goal:** Implement authenticated cumulative/selective ACKs, verified-payload NACKs, exact-byte retransmission, bounded memory, standalone Metadata ACKs, backoff, and safe rekey draining.

**Dependencies:** P0.

### Tasks

| ID | Work | Primary code and tests |
|---|---|---|
| P1.1 | Add `EXT_SACK_NACK` bit 8 to typed TLV storage, parsing, encoding, fixed-length checks, and capacity accounting. Include the 32-byte record in `msize` calculations. | `port/src/chan/{tlv,wire}.rs`, `sys/src/libstd_r9/examples/r9-9p/src/tlv.rs`, `port/tests/aead_tlv.rs` |
| P1.2 | Implement a generation-scoped receive ACK tracker with the locked `ack_floor`, sentinel, SACK-bit, monotonicity, and duplicate rules. Keep it distinct from replay and VFS commit state. | New `port/src/chan/reliability.rs`, `crypto/src/lane.rs` only if replay API changes are needed |
| P1.3 | Add bounded send-side retained-frame storage keyed by full transport identity. Retain exact sealed inner packets and enforce sequence-distance and byte ceilings before sealing. | `port/src/chan/{transport,reliability}.rs`, `port/src/aead_loop.rs` |
| P1.4 | Implement cumulative/SACK retirement, NACK retransmission, timeout scanning, RTT estimation, and truncated exponential backoff using the P0 monotonic timers. | `port/src/chan/reliability.rs`, `port/src/chan/transport.rs`, `port/src/devmnt.rs`, `port/src/exportfs.rs` |
| P1.5 | Emit NACKs only for detailed Stage-1-pass/Stage-2-fail outcomes. Add per-sequence cooldown, aggregate rate limiting, and bounded history. | `port/src/chan/transport.rs`, `port/src/mesh_route.rs`, `port/src/chan/reliability.rs` |
| P1.6 | On duplicate valid frames, schedule refreshed ACK state without redispatching the body to VFS, stream, pager, or application. | `port/src/chan/transport.rs`, `port/src/devmnt.rs`, `port/src/exportfs.rs`, `port/src/pager_bridge.rs` |
| P1.7 | Add `Tack=142/Rack=143` on Metadata with feature-gated `NOTAG`, zero FID/body, and `EXT_SACK_NACK`. Consume them before ordinary RPC demux and never ACK them. Update applicable userland message/demux codecs as well. | `port/src/chan/{msg,wire,transport}.rs`, `port/src/mesh_route.rs`, `port/src/devmnt.rs`, `port/src/exportfs.rs`, `sys/src/libstd_r9/examples/r9-9p/src/{fcall,serve}.rs`, `tools/r9term/crates/r9term-proto` |
| P1.8 | Piggyback current ACK state on reverse BulkPage traffic and emit coalesced standalone ACKs after the 5 ms default delay when no piggyback opportunity occurs. Emit NACK-bearing `Tack/Rack` immediately, subject to cooldown/rate limits. | `port/src/chan/reliability.rs`, `port/src/aead_loop.rs`, `port/src/exportfs.rs` |
| P1.9 | Drain each endpoint’s own BulkPage send direction before its `Trekey` or `Rrekey` MARKER. Add `REKEY_CANCEL=3` in either control direction with `generation_le = g+1` and zero confirm, session-wide only before any direction cuts over. Resume `g` only when neither direction has cut over and both remain below their hard ceilings; MARKER/CANCEL crossing or cancellation after cutover fails closed. | `port/src/chan/{msg,transport}.rs`, `port/tests/aead_transport.rs` |
| P1.10 | Extend the in-memory link with payload flips, loss, duplication, reordering, delayed ACKs, persistent holes, and idle timers. | `port/tests/common/aead_link.rs`, `port/tests/aead_transport.rs` |

### P1 gates

- `aead_transport_stage1_verified_nack_and_cum_ack`
- `aead_transport_retransmit_exact_bytes_and_sequence_floor`
- `aead_transport_sack_sentinel_and_retirement_arithmetic`
- `aead_transport_standalone_ack_metadata_no_loop`
- `aead_transport_duplicate_valid_frame_refreshes_ack_without_redispatch`
- `aead_transport_retained_byte_and_sequence_backpressure`
- `aead_transport_rekey_drains_client_and_server_bulk_directions`
- `aead_transport_rekey_cancel_valid_in_either_direction_before_cutover`
- `aead_transport_rekey_marker_cancel_crossing_fails_closed`
- `aead_transport_rekey_never_resumes_cutover_generation`
- `aead_transport_tlv_overhead_never_exceeds_msize`

Required scenarios include ACK loss, an idle receiver, persistent sequence holes with later SACK retirement, NACK replay storms, zero-payload credit frames, retained frames in both rekey directions, cancellation in each control direction, MARKER/CANCEL crossing, and byte-for-byte comparison of original and retransmitted inner packets. A standalone ACK carrying only `EXT_SACK_NACK` has a byte-exact 76-byte frame (28-byte header + 32-byte TLV record + 16-byte Header MAC).

### P1 RFC landing

- §4.3: feature-gated `NOTAG` exception for `Tack/Rack`.
- §4.4: transport ACK versus replay/VFS semantics and duplicate handling.
- §4.5: `EXT_SACK_NACK` record and arithmetic.
- §6.1: opcodes 142/143.
- §6.3.5: bidirectional send-direction drains, session-wide `REKEY_CANCEL` in either control direction, and fail-closed MARKER/CANCEL crossing or post-cutover cancellation.
- New §6.3.6: reliable BulkPage state machine, standalone ACKs, memory bounds, and backoff.
- Appendix A: P1 history and gate pins.

**Exit:** All P1 scenarios pass twice on default/scalar backends, retained memory never exceeds policy, legacy peers never receive ACK opcodes/TLVs, and no application commit is inferred from transport ACK alone.

## 6. P2 — BulkPage multipath scheduling and failover

**Goal:** Stripe independent BulkPage streams/RPCs over multiple authenticated datagram routes and retransmit at most one outstanding frame per stream onto a healthy alternate route.

**Dependencies:** P1.

### Tasks

| ID | Work | Primary code and tests |
|---|---|---|
| P2.1 | Replace `MeshPeer`’s single endpoint with a fixed four-route table and separate local `route_epoch`. Remove endpoint-move increments of `path_epoch_le`; bind that field only to rekey generation. | `port/src/mesh_route.rs`, `port/tests/aead_transport.rs` |
| P2.2 | Implement route-aware datagram send/receive adapters shared by `devmnt` and `exportfs`. Admit/rebind endpoints only after full inner authentication and peer/source validation. | `port/src/{mesh_route,aead_loop,devmnt,exportfs,mesh}.rs` |
| P2.3 | Add route-affinity scheduling by `stream_id` or RPC tag. Assign new independent work round-robin across healthy routes; never round-robin frames within one stream. | `port/src/mesh_route.rs`, `port/src/devmnt.rs`, `port/src/exportfs.rs` |
| P2.4 | Enforce one unacknowledged data frame per stream/RPC, including failover. Independent streams can use the global P1 sequence/byte windows concurrently. | `port/src/chan/reliability.rs`, `port/src/devmnt.rs`, `port/src/exportfs.rs` |
| P2.5 | Track route RTT, consecutive payload/timeout failures, health, and degradation. Rebind retained exact inner packets to a healthy alternate route with a fresh outer shim. | `port/src/mesh_route.rs`, `port/src/chan/reliability.rs` |
| P2.6 | Integrate route health with existing soft-mount/deadline behavior without conflating full session renegotiation/reclaim with same-session route failover. | `port/src/aead_loop.rs`, `port/src/union.rs`, `port/src/mesh.rs` |
| P2.7 | Build concurrent client-process and concurrent `exportfs` fixtures so the tests generate real independent traffic without requiring a new prefetch subsystem. | `port/tests/common/aead_link.rs`, multi-VM gate scripts |

### P2 gates

- `aead_transport_multipath_striping_and_route_failover`
- `aead_transport_multipath_one_outstanding_per_stream`
- `aead_transport_route_failover_replays_identical_inner_packet`
- `aead_transport_path_epoch_changes_only_on_rekey`
- `aead_transport_multipath_respects_global_replay_and_byte_windows`

The main integration gate stripes at least eight independent 8-page transfers over two simulated routes, drops route 0 mid-transfer, and proves ordered completion per stream, exact retransmission, no duplicate VFS delivery, and no replay-window violation. Latency-weighted scheduling is not an exit requirement.

### P2 RFC landing

- §4.1: route tables, authenticated endpoint admission, local route epoch versus rekey `path_epoch_le`.
- §6.3.2: BulkPage-only affinity, one-outstanding rule, failover, and global window bounds.
- Appendix A: P2 history and gate pins.

**Exit:** Two-route fault-injection and relevant multi-VM tests pass twice; Metadata and TCP behavior are unchanged.

## 7. P3 — RAS callbacks and binary producers

**Goal:** Deliver proactive, typed RAS events over Control without touching lease state, and expose bounded binary telemetry through the Phase 19 OBIN architecture.

**Dependencies:** P0. Phase 19 `OBIN-01` interfaces are either landed first or the required minimal open-time subset is explicitly pulled into P3 with the same contract.

### Tasks

| ID | Work | Primary code and tests |
|---|---|---|
| P3.1 | Add `Tfault_event=140/Rfault_ack=141`, exact 60-byte event and 9-byte ACK bodies, validation, and feature-gated dispatch. | `port/src/chan/{msg,wire}.rs`, `port/src/exportfs.rs`, `port/src/devmnt.rs`, `sys/src/libstd_r9/examples/r9-9p/src/{fcall,serve}.rs` |
| P3.2 | Treat negotiated `FEAT_RAS_CALLBACKS` as a session-wide all-kind subscription. Implement source validation, event-sequence deduplication, and tag/kind-correlated ACKs. Duplicate events are ACKed without re-enqueueing. | `port/src/exportfs.rs`, `port/src/devmnt.rs`, new `port/src/ras.rs` |
| P3.3 | Implement the bounded client event ring and locked overflow policy/counter. Prove RAS traffic never calls the lease broker. | `port/src/ras.rs`, `port/src/devmnt.rs`, `port/src/lease.rs` |
| P3.4 | Add `/dev/ras/events` and `/dev/ras/overflow` with explicit little-endian codecs, partial-record rejection, and ASCII defaults. | New `port/src/devras.rs`, `port/src/ras.rs`, architecture device configuration |
| P3.5 | Propagate `EXT_OBINARY` through normal open/namec/devmnt/exportfs paths and store per-open format state. Add versioned binary `/proc/<pid>/status` while preserving ASCII compatibility. | `port/src/{namec,devmnt,exportfs,devproc}.rs`, `sys/src/libstd_r9/examples/r9-9p/src/serve.rs` |
| P3.6 | Add simulated event sources first, then link/union degradation, RK3588 thermal alarms, GPU fault counters, migration begin/commit/abort, and the P5 writeback-error hook. | `port/src/{mesh,union,devgpu,proc_mig,ras}.rs`, `drivers/src/soc/rk3588_thermal_fan.rs` |
| P3.7 | Prove the P0 asynchronous pump delivers to idle runtimes and the ordered Control queue prevents sequence/write inversion under concurrent RAS and lease producers. | `port/src/{devmnt,exportfs,mesh}.rs`, `port/tests/aead_semantics.rs` |

### P3 gates

- `aead_control_proactive_fault_callback_delivers_ras`
- `aead_control_ras_ack_correlation_never_mutates_lease`
- `aead_control_ras_duplicate_ack_without_reenqueue`
- `aead_control_ras_ring_overflow_accounting`
- `aead_control_concurrent_producers_preserve_sequence_write_order`
- `aead_obinary_ras_and_proc_reject_unaligned_or_truncated_reads`

Byte-exact pins cover the 136-byte sealed `Tfault_event` frame and 85-byte sealed `Rfault_ack` frame with no extension TLVs. The gate must prove actual idle-runtime delivery, not a manual call to `service_callbacks`.

### P3 RFC landing

- §6.1: opcodes 140/141 and callback direction.
- New §6.3.7: event/ACK bodies, deduplication, ring overflow, and ordered delivery.
- §4.5/Phase 19 cross-reference: OBIN open-time producer behavior.
- Appendix A: P3 history and gate pins.

**Exit:** Simulated and available hardware events arrive asynchronously, no lease state changes, malformed/truncated binary reads fail cleanly, and ASCII behavior is unchanged.

## 8. P4A — Pager integrity manifests and recovery

**Goal:** Verify the exact materialized 4 KiB page against an authority-bound digest and recover from post-ingress corruption outside trap context.

**Dependencies:** P0 and P1.

### Tasks

| ID | Work | Primary code and tests |
|---|---|---|
| P4A.1 | Add variable-length `EXT_PAGE_MANIFEST` bit 9 with 1–8 entries, identity/index/length validation, and worst-case `msize` accounting. | `port/src/chan/{tlv,wire}.rs`, `sys/src/libstd_r9/examples/r9-9p/src/tlv.rs`, `port/tests/aead_tlv.rs` |
| P4A.2 | Add an explicit `ExportVfs` page-manifest capability. Only authorities that can produce correct per-page digests opt in; mutable/default `SimpleVfs` does not become content-addressed by volatility alone. | `port/src/exportfs.rs`, VFS implementations, test fixtures |
| P4A.3 | Generate and validate manifests on eligible `Rread/Rstream` replies. Bind authority/QID/version/page indices to the authenticated request and compute each digest over valid plaintext plus zero suffix. Reject transient short reads as pager-manifest candidates; only authoritative object-page lengths are eligible. | `port/src/exportfs.rs`, `port/src/chan/msg.rs`, `port/src/devmnt.rs` |
| P4A.4 | Add seqlock/atomic sidecars containing digest and recovery coordinates to both copying and direct-frame ingress. Update publication, restaging, abort, and clearing consistently. | `ds/src/aead_pager.rs`, `port/src/pager_bridge.rs`, `port/src/aead_loop.rs` |
| P4A.5 | In `SessionPageMaterializer`, hash after suffix zeroing and before commit. Add constant-time comparison, scratch scrubbing, and `MemoryIntegrityMismatch`. | `port/src/pager_bridge.rs`, `crypto/src/mac.rs`, `ds/src/aead_pager.rs` |
| P4A.6 | Quarantine mismatched tickets/PFNs and preserve the specific error through both architecture fault handlers. Prevent immediate retry of the same corrupted ticket. | `ds/src/aead_pager.rs`, `x86_64/src/fault.rs`, `aarch64/src/fault.rs` |
| P4A.7 | Implement process/kernel-worker refetch with recovery handle, file offset, valid length, expected identity, bounded retry count, and park/wake-or-fail semantics. No network RPC in trap context. | `port/src/{pager_bridge,devmnt,kproc}.rs`, `{x86_64,aarch64}/src/{fault,exec}.rs` |
| P4A.8 | Reset retry count on clean restage. Make retiring-generation mismatch fail closed with complete slot/key cleanup and no in-drain refetch. | `ds/src/aead_pager.rs`, `port/src/{pager_bridge,chan/transport}.rs` |
| P4A.9 | Keep migration and sparse/LZ4 paths unchanged and explicitly outside the gate scope. | Scope assertions in tests and RFC |

### P4A gates

- `aead_pager_catches_post_ingress_dram_bit_flip`
- `aead_pager_manifest_rejects_wrong_identity_index_or_valid_len`
- `aead_pager_short_tail_digest_covers_canonical_zero_suffix`
- `aead_pager_worker_refetch_runs_outside_trap_context`
- `aead_pager_corrupted_ticket_cannot_retry_unchanged`
- `aead_pager_retiring_generation_mismatch_fails_closed`
- `aead_pager_manifest_overhead_never_exceeds_msize`

Run the bit-flip test through both `stage_verified_bulk` and direct `open_page`, in-place and out-of-place resolution, full and short pages, concurrent faults/restaging, and default/scalar backends. Assert zero commit calls and no user mapping before clean recovery.

### P4A RFC landing

- §4.5: `EXT_PAGE_MANIFEST` layout and capacity rules.
- §§5.2/6.2: authority binding and eligible response semantics.
- §9.1: exact committed-page digest, sidecar consistency, quarantine, and out-of-trap recovery.
- Appendix A: P4A history and gate pins.

**Exit:** Corruption is never committed, recovery performs no trap-context RPC, unmanifested pager staging follows mount policy, and migration/sparse/LZ4 behavior is unchanged.

## 9. P4B — NUMA-local allocation

**Goal:** Add firmware-derived memory domains and local-first consumer-frame allocation without changing correctness or claiming locality for in-place pages.

**Dependencies:** P0. No wire feature depends on P4B.

### Tasks

| ID | Work | Primary code and tests |
|---|---|---|
| P4B.1 | Parse x86_64 SRAT/SLIT and aarch64 DT proximity domains. Build PFN-range and CPU-to-domain maps with domain 0 fallback. | `x86_64/src/platform/q35/acpi.rs`, `x86_64/src/{smp,pagealloc}.rs`, `aarch64/src/{smp,pagealloc}.rs`, DT code |
| P4B.2 | Add domain-aware clean/dirty pools to `port::palloc`, preserving global active/managed/pin accounting and lock ranks. | `port/src/palloc.rs`, allocator tests |
| P4B.3 | Implement local-first allocation, free-to-origin-domain, remote fallback, high-water refill, eviction, and zeroing. | `port/src/palloc.rs`, architecture allocation wrappers |
| P4B.4 | Prevent 2 MiB block formation across domains and preserve promotion/demotion correctness. | `port/src/palloc.rs`, architecture VM/promotion paths |
| P4B.5 | Thread consumer-domain hints through fault allocation and `ArchFaultCommit`. Apply the guarantee only to out-of-place materialization; document in-place retention. | `port/src/pager_bridge.rs`, `{x86_64,aarch64}/src/{aead_fault,fault,swap_arch}.rs` |
| P4B.6 | Add simulated two-domain tests and firmware-topology boot fixtures. Do not infer memory affinity by slicing APIC/MPIDR bits. | `port` allocator tests, `nix/gates`, architecture gate scripts |

### P4B gates

- `numa_local_allocation_and_remote_fallback`
- `numa_free_returns_to_origin_domain`
- `numa_pin_highwater_eviction_and_zeroing_preserved`
- `numa_superpage_never_spans_domains`
- `numa_out_of_place_fault_frame_is_fault_local`
- `numa_single_domain_fallback_is_unchanged`

### P4B RFC landing

- §9.2: implemented NUMA-local allocation profile, out-of-place scope, in-place exclusion, and remote fallback.
- Appendix A: P4B history and gate pins.

**Exit:** Simulated and available firmware-topology tests pass twice, single-domain behavior is unchanged, and no local-memory shortage causes premature failure while remote memory is available.

## 10. P5A — Lease correctness and durable sync

**Goal:** Establish real exclusive-write grants/revocation, complete dirty tracking, generation-fenced writes, and the four-tier durability contract before introducing asynchronous local completion.

**Dependencies:** P0, P1, P3.

### Tasks

| ID | Work | Primary code and tests |
|---|---|---|
| P5A.1 | Propagate nonzero lease generations and granted modes through `exportfs` replies and `devmnt` handling. | `port/src/{exportfs,devmnt,lease}.rs` |
| P5A.2 | Add exclusive-owner revocation/downgrade, conflicting-access arbitration, and generation/status-validated ACKs. | `port/src/lease.rs`, `port/src/exportfs.rs`, `port/src/devmnt.rs` |
| P5A.3 | Replace limited dirty bits with complete dirty byte/page-range tracking and retrieval. Define write quiescing during revoke snapshots. | `port/src/lease.rs`, `port/src/devmnt.rs` |
| P5A.4 | Add mandatory `EXT_LEASE_FENCE` bit 7 and capacity accounting. Bind client identity to the authenticated pooled session and validate every drained write’s generation. | `port/src/chan/{tlv,wire}.rs`, `port/src/exportfs.rs`, `port/src/devmnt.rs`, `sys/src/libstd_r9/examples/r9-9p/src/tlv.rs` |
| P5A.5 | Add `Tsync=144/Rsync=145`, whole-FID generation validation, and `ExportVfs::sync`. Define unsupported/non-burst behavior and `Rerror` propagation. | `port/src/chan/{msg,wire}.rs`, `port/src/exportfs.rs`, `port/src/devmnt.rs`, `sys/src/libstd_r9/examples/r9-9p/src/{fcall,serve}.rs`, VFS implementations |
| P5A.6 | Implement dirty close and revoke barriers as drain plus successful `Tsync`. On close-barrier failure, do not emit `Tclunk`; retain the local handle/journal. Add sticky error propagation and RAS kind-5 events. | `port/src/{devmnt,exportfs,lease,ras}.rs` |
| P5A.7 | Pin the five-second revoke timeout: no success ACK on failure, server fencing, and no late write accepted under an old generation. | `port/src/lease.rs`, `port/src/exportfs.rs`, `port/src/devmnt.rs` |

### P5A gates

- `aead_lease_exclusive_grant_and_revoke_roundtrip`
- `aead_lease_ack_validates_tag_kind_qid_generation_and_status`
- `aead_lease_fenced_write_rejects_stale_client_or_generation`
- `aead_tsync_success_means_exportvfs_durable_commit`
- `aead_lease_revoke_timeout_never_emits_false_success`

### P5A RFC landing

- §4.5: mandatory `EXT_LEASE_FENCE` and old-peer fail-closed behavior.
- §6.1: opcodes 144/145.
- §6.3.3: exclusive revocation and validated ACK behavior.
- New §6.3.8: `Tsync` and the four durability tiers.
- Appendix A: P5A history and gate pins.

**Exit:** Synchronous writes still work, exclusive grants/revokes are real, stale generations are rejected, and `Rsync` cannot complete before the VFS durability hook succeeds.

## 11. P5B — NVMe burst journal and asynchronous drain

**Goal:** Complete eligible writes after persistent local journal commit, drain asynchronously, and preserve coherence, recovery, and durability under revocation and crashes.

**Dependencies:** P5A.

### Tasks

| ID | Work | Primary code and tests |
|---|---|---|
| P5B.1 | Define the versioned block-journal format: superblock, sequence numbers, client/generation identity, byte ranges, payload checksums, atomic commit marker, and recovery watermark. | New `port/src/burst.rs`, journal host tests |
| P5B.2 | Add explicit flush/FUA propagation through the block-device abstraction used by the journal. Reuse synchronous NVMe support without pretending `#S` already has journal semantics. | `drivers/src/storage/nvme.rs`, `port/src/{swap_blk,devsd,burst}.rs` |
| P5B.3 | Implement atomic append/commit, overlapping-range order, bounded capacity, crash scanning, idempotent replay/quarantine, and reclamation only after Durable Commit. | `port/src/burst.rs`, host crash-model tests |
| P5B.4 | Under `MNT_BURST_BUFFER` and ExclusiveWrite, copy application data into the journal and synthesize `Rwrite` only after persistent local commit. | `port/src/{devmnt,lease,burst}.rs` |
| P5B.5 | Add a `kproc` drain worker with bounded queues, overlapping-write ordering, generation-fenced batches, revocation priority, and application backpressure. | `port/src/{burst,kproc,devmnt,exportfs}.rs` |
| P5B.6 | Implement sticky writeback errors on `Tsync`, the dirty-close operation, and RAS kind 5. A failed dirty-close barrier emits no wire `Tclunk`. Preserve journal contents for diagnosis/recovery. | `port/src/{burst,devmnt,ras}.rs` |
| P5B.7 | On revoke timeout or offline lease loss, quarantine un-drained ranges. Add a privileged recovery interface that exposes identity/generation/error and permits replay only while authority is proven current. | `port/src/{burst,devmnt,lease}.rs`, recovery device/namespace |
| P5B.8 | Add hard-kill and fault-injection gates for partial journal records, device flush failure, drain failure, reconnect after fencing, overlapping writes, and journal reclamation. | `port/tests`, `nix/gates`, `gates/x86_64`, `gates/aarch64` |

### P5B gates

- `aead_lease_burst_buffer_flushes_before_revoke_ack`
- `aead_burst_rwrite_waits_for_persistent_local_commit`
- `aead_burst_stale_generation_never_overwrites_new_owner`
- `aead_burst_revoke_timeout_quarantines_without_false_ack`
- `aead_burst_crash_recovers_or_quarantines_every_committed_record`
- `aead_burst_overlapping_writes_preserve_order`
- `aead_burst_sync_close_and_ras_surface_sticky_errors`
- `aead_burst_capacity_and_backpressure_are_bounded`

### P5B RFC landing

- §7: local-persistent `Rwrite`, journal ordering, asynchronous drain, sticky errors, revoke barrier, and quarantine.
- §11: stale-drain and recovery threat mitigations.
- Appendix A: P5B history and gate pins.

**Exit:** Every locally acknowledged record is remotely durable, recoverable, or explicitly quarantined after every tested failure; no stale write reaches a newer owner and no false revoke/close/sync success is emitted.

## 12. P6A — Rank-private checkpoint sharding

**Goal:** Distribute independent rank segments deterministically across union targets without pretending to reconstruct a shared file.

**Dependencies:** P5 for checkpoint durability semantics; basic union routing may be prototyped after P0 but must not land before its final dependency review.

### Tasks

| ID | Work | Primary code and tests |
|---|---|---|
| P6A.1 | Define mount configuration for `(run_id, rank, layer_count)` and domain-separated BLAKE3 layer selection. | `port/src/union.rs`, mount option parsing |
| P6A.2 | Include run/rank in segment names and route creates to the selected layer instead of the first eligible `MCREATE` member. | `port/src/{union,namec}.rs` |
| P6A.3 | Use `Tcompound(Walk -> Create)` followed by `Tstream/Twrite`; preserve the single-mutator compound contract and lease acquisition. | `port/src/{devmnt,exportfs}.rs` |
| P6A.4 | Keep ordinary file I/O on the selected rank layer. Merge directory listings only through existing union behavior; do not merge same-name file contents. | `port/src/{union,namec}.rs` |
| P6A.5 | Return an error if the selected active layer degrades; never silently move an active rank’s output. | `port/src/union.rs`, soft-mount/deadline paths |
| P6A.6 | Gate deterministic distribution, rank isolation, degraded-target errors, compound mutation count, and read-back of every rank segment. | `port/tests/union_test.rs`, multi-target integration gates |

### P6A gates

- `aead_checkpoint_rank_private_shard_mapping`
- `aead_checkpoint_create_then_stream_preserves_compound_contract`
- `aead_checkpoint_never_merges_same_name_file_contents`
- `aead_checkpoint_degraded_selected_layer_fails_cleanly`

### P6A RFC landing

- §8: rank-private sharded checkpoint mode and explicit non-reconstruction rule.
- Appendix A: P6A history and gate pins.

## 13. P6B — Future shared-file reconstruction

P6B is intentionally not implementation-ready. Before planning it, lock a separate manifest specification covering:

- Logical-to-physical byte-range mapping.
- Manifest versioning, authority, crash consistency, and snapshot semantics.
- Concurrent rank completion and publication.
- Read assembly, short reads, holes, and degraded shards.
- Lease/generation behavior and burst-buffer interaction.
- Recovery from partially published checkpoints.

Do not use Roaring `(parent_qid, name)` filters or deterministic union hashing as a substitute for this manifest.

## 14. P6C — I/O forwarding aggregation

**Goal:** Add bounded upstream forwarding proxies without weakening identity, ordering, or durability.

**Dependencies:** P5B.

### Tasks

| ID | Work | Primary code and tests |
|---|---|---|
| P6C.1 | Implement an upstream `ExportVfs` client adapter with per-principal capability isolation and authenticated upstream sessions. | `port/src/{exportfs,devmnt,mesh}.rs` |
| P6C.2 | Add bounded forwarding queues and batching. Coalesce only operations whose ordering and failure semantics are preserved; never reorder overlapping writes. | New `port/src/forward.rs`, `port/src/exportfs.rs` |
| P6C.3 | Keep transport ACK, upstream write acceptance, authoritative publication, and durability distinct. Define which completion tier each proxy response represents. | `port/src/{forward,exportfs}.rs` |
| P6C.4 | Make `Tsync` drain the proxy queue and complete only after upstream Durable Commit. Propagate sticky upstream failures. | `port/src/{forward,exportfs,devmnt}.rs` |
| P6C.5 | Integrate lease fences and revocation so a proxy cannot forward stale generations after upstream ownership changes. | `port/src/{forward,lease,exportfs}.rs` |
| P6C.6 | Gate queue bounds, per-user isolation, overlap ordering, upstream failure, proxy restart, stale generation rejection, and end-to-end sync durability. | `port/tests`, multi-node forwarding gates |

### P6C gates

- `aead_forwarding_preserves_principal_and_overlap_order`
- `aead_forwarding_queue_and_backpressure_are_bounded`
- `aead_forwarding_tsync_waits_for_upstream_durable_commit`
- `aead_forwarding_stale_generation_is_rejected`
- `aead_forwarding_failure_never_returns_false_success`

### P6C RFC landing

- §8: forwarding aggregation, ordering, identity, and durability rules.
- Appendix A: P6C history and gate pins.

## 15. Cross-phase verification matrix

| Area | Required fault injection | Required integration |
|---|---|---|
| Negotiation | Missing/trailing masks, unknown bits, dependency stripping, active downgrade | Legacy and feature-aware kernel/userland peers |
| Reliability | Payload flip, loss, duplication, reorder, ACK loss, idle timers, persistent holes | Two-node datagram mount and stream traffic |
| Multipath | Route loss, delayed route, endpoint movement, rekey during failover | Two simulated routes plus relevant multi-VM topology |
| RAS | Duplicate/stale events, ring overflow, concurrent producers, malformed binary reads | Idle runtime delivery and available thermal/GPU/migration sources |
| Pager | Post-Stage-2 ciphertext flip, wrong manifest, short tail, concurrent restage | Both architectures, both ingress paths, out-of-trap recovery |
| NUMA | Local pressure, remote fallback, domain freeing, superpage boundaries | Simulated domains and available firmware topology |
| Burst | Partial journal, flush failure, drain failure, revoke timeout, hard kill, stale generation | NVMe-backed multi-boot and multi-node coherence |
| Sharding/forwarding | Selected-layer failure, overlapping writes, proxy failure, stale generation | Multi-target checkpoint and upstream proxy gates |

Every phase also runs the existing host suites, relevant two-VM stream/lease/union gates, x86_64 and aarch64 build/clippy legs, and the q35 golden gate. New architecture unsafe blocks are documented in `UNSAFE-AUDIT.md`; `HowItWorks.md` is updated when the corresponding behavior lands.

## 16. Completion definition

The program is complete when:

- P0–P6A and P6C have landed with their gates and RFC amendments.
- Legacy peers operate with feature mask zero and unchanged behavior.
- Reliable retransmission cannot reuse a nonce with different plaintext and cannot strand an old frame outside the replay window.
- Initial multipath preserves per-stream ordering during failover.
- RAS delivery is asynchronous, deduplicated, bounded, and isolated from leases.
- Every manifest-verified pager mismatch is rejected before commit and recovered outside trap context or fails closed during rekey drain.
- NUMA remains an optimization with correct single-domain and remote fallback.
- Every burst-journal record is durable, recoverable, or explicitly quarantined after failure.
- Rank-private sharding makes no shared-file claim, and forwarding preserves identity/order/durability.
- P6B remains explicitly future work until its separate manifest specification is locked.
