# 9P2000.aead Resilience Program — Live Execution Dashboard

**Integration branch:** `aead/integration`  
**Integration worktree:** `/Users/neilskinner/code/r9-wt-aead-integration`  
**Baseline:** `f2230594` (spec/plan baseline) + `915c1e4a` (P0 shared skeletons)  
**Owner approvals required:** cumulative `port/src` diff at each phase stop; no push without explicit approval; new unsafe-holding module approval.

**Owner approval / landing:** Owner approved merging the program to `main` on 2026-12-23; `aead/integration` was fast-forwarded into local `main` at `a5643c25` (88 commits ahead of `origin/main`; not pushed). Venue-only gates remain outstanding.

## P0 — Common protocol foundations

| Task | Status | Worktree / branch | Owner | Files | RED | GREEN | Notes |
|---|---|---|---|---|---|---|---|
| P0.1 Lease callback exact lengths | DONE | `aead/p0-negotiation`, `aead/p0-userland` | negotiation + userland | `port/src/chan/msg.rs`, `lease.rs`, `aead_wire.rs`, r9-9p `fcall.rs` | `2ea7ee02`, `40607241` | `4dd20340`, `b4b71b30` | checked `num_blocks * 8`; invalid fixture fixed; r9-9p mirrored |
| P0.2 Version feature tails + negotiation | DONE | `aead/p0-negotiation`, `aead/p0-userland` | negotiation + userland | `port/src/{devmnt,exportfs,aead_loop,exportfs/segments}.rs`, r9-9p | `40607241` | `7797f9fa`, `305c1c06`, `3f2646ca` | locked tails 0/4 and 0/2/6; legacy retry helper; transcript absorption; policy refusal |
| P0.3 Feature-mask type + policy API | DONE | `aead/integration`, `aead/p0-negotiation` | integration owner | `port/src/features.rs`, `devmnt`, `exportfs` | - | `915c1e4a`, `305c1c06` | `IMPLEMENTED_FEATURES = 0` in P0; intersection/closure/policy |
| P0.4 Detailed ingress outcomes | DONE | `aead/p0-transport` | transport owner | `port/src/chan/transport.rs`, `chan/ingress.rs`, `mesh_route.rs` | `6a9b43d7` | `bd25c538` | detailed fail-closed/lossy APIs; duplicate/payload-MAC classified; mesh_route detailed |
| P0.5 Extension preservation | DONE | `aead/p0-negotiation`, `aead/p0-userland` | negotiation owner | `port/src/{aead_loop,devmnt,exportfs}.rs`, r9-9p `serve.rs` | - | `305c1c06`, `7797f9fa` | `WireExtensions` preserved through sealed/local read adapters; callback/RPC demux keeps `AuthenticatedFrame` |
| P0.6 Callback allocation + ordered Control queue | DONE | `aead/p0-callbacks`, `aead/p0-negotiation` | callback + negotiation | `port/src/{callback.rs,callback_pump.rs,lease.rs,exportfs.rs,devmnt.rs}` | - | `ec9ae01c`, `305c1c06`, `3f2646ca` | `CallbackKind`, `PendingCallbacks`, ordered Control queue, validated Rlease_ack, distinct tags |
| P0.7 Async idle callback pump | DONE | `aead/p0-callbacks`, `aead/p0-negotiation` | callback + negotiation | `port/src/{devmnt.rs,aead_loop.rs,callback_pump.rs}` | - | `ec9ae01c`, `305c1c06`, `3c9a069a` | `register_idle_mnt`/`poll_sessions`; idle callbacks ordered; no deadlock with RPC |
| P0.8 Monotonic timer + explicit datagram config | DONE | `aead/p0-transport`, `aead/p0-callbacks` | transport + callbacks | `port/src/{clock.rs,chan/transport.rs,devmnt.rs,exportfs.rs}` | - | `bd25c538`, `ec9ae01c`, `3f2646ca` | monotonic timer constants/helpers; explicit `TransportConfig::{new,legacy,datagram}` in production paths |
| P0.9 r9term advisory skip + userland regressions | DONE | `aead/p0-userland` | userland owner | `tools/r9term/crates/r9term-proto/src/mux.rs`, r9-9p `tlv.rs`, `port/tests/aead_tlv.rs` | `40607241` | `4810945f`, `7797f9fa` | r9term skips unknown advisory with strict framing; r9-9p regression; bit 9 -> bit 10 in port test |
| P0.10 Threat model, RFC status matrix, docs | DONE (`4f34715f`) | `aead/p0-docs` | docs owner | `docs/threat-model.md`, `.planning/rfc-9p2000-aead.md`, `HowItWorks.md` | - | - | P0 RFC landing only: §6.1.1 version tails/registry, §6.3.3 checked range validation, Appendix A.1/A.2/A.3; dated threat-model P0 section; HowItWorks P0 subsection; feature bits remain zero/disabled |
| P0.11 Roadmap/requirements/state registration | DONE (`07ab2393`) | `aead/p0-docs` | docs owner | `.planning/{ROADMAP,REQUIREMENTS,STATE}.md` | - | - | no reuse of completed phase numbers; new v4.2 phases 21-30 + AEAD-01..AEAD-10 + append-only STATE note |

**Execution intake mapping (P0.11, 2026-12-23):** local labels map to new GSD phases P0 -> 21, P1 -> 22, P2 -> 23, P3 -> 24, P4A -> 25, P4B -> 26, P5A -> 27, P5B -> 28, P6A -> 29, P6C -> 30; P6B is future work requiring a separately locked manifest specification (no phase/requirement ID yet). Requirement IDs `AEAD-01`..`AEAD-10` are registered in `.planning/REQUIREMENTS.md` with traceability rows, and all phase gate names from the implementation plan are listed under Phases 21-30 in `.planning/ROADMAP.md`. Phase 21 (P0) is complete on `aead/integration`; all other new phases are Planned or in progress.
| P0 RED gate pins | DONE | `aead/p0-red`, `aead/p0-userland` | RED + userland | `port/tests/aead_p0_resilience.rs`, r9term/r9-9p tests | `5a566ff9`, `40607241` | `ac73b27f` | all six gate names plus supporting pins |
| P0 xtask registration | DONE | `aead/integration` | integration owner | `xtask/src/test9p.rs` | - | `f170b229` | registered `aead_p0_resilience`; 36 legs including scalar twins |

### P0 gate status

- [x] `aead_lease_callback_wire_exact_lengths`
- [x] `aead_negotiate_feature_mask_intersection_and_legacy_fallback`
- [x] `aead_negotiate_required_feature_downgrade_is_refused`
- [x] `aead_transport_ingress_reports_stage_generation_lane_and_seq`
- [x] `aead_control_callback_pump_services_idle_client_in_order`
- [x] `aead_userland_unknown_advisory_records_skip_cleanly`

### P0 verification

| Check | Run 1 | Run 2 | Notes |
|---|---|---|---|
| `cargo xtask check` | PASS (`/Users/neilskinner/code/r9/target/aead-p0-check.log`) | - | `CHECK_EXIT:0` |
| `cargo xtask clippy` | PASS (`/Users/neilskinner/code/r9/target/aead-p0-clippy.log`) | - | `CLIPPY_EXIT:0` |
| `cargo xtask test` | PASS (`aead-p0-fulltest3.log`, clean worktree at `c8357d6b`) | - | 1st full run caught docs-only `locked` wording in threat-model; fixed by `b26ad50f`/`c8357d6b`; re-run PASS |
| `cargo xtask test-9p` | PASS (`aead-p0-test9p-run1.log`, 36 legs) | PASS clean worktree `/Users/neilskinner/code/r9-wt-aead-p0-verify` at `ac73b27f` | default + scalar |
| `cargo xtask test-user` | PASS (`aead-p0-testuser.log`) | PASS clean worktree at `ac73b27f` | userland/r9term |
| `git diff --check` | PASS | PASS | - |
| q35 boot-to-rio golden | GATE-VENUE/not run | GATE-VENUE/not run | QEMU venue evidence outstanding |

## File-ownership matrix (P0)

| File / area | Single owner | Other agents |
|---|---|---|
| `port/src/{devmnt,exportfs,aead_loop,chan/transport,mesh_route,lease,mesh}.rs` | P0 integration owner | no concurrent edits; changes land through integration cherry-pick |
| `port/src/features.rs`, `callback.rs`, `clock.rs`, `chan/ingress.rs` | integration owner (skeleton established) | read-only consumers |
| `port/src/chan/{msg,tlv,wire}.rs` | P0 wire owner (integration) | userland mirrors in separate tree |
| `port/tests/aead_p0_resilience.rs` | P0 RED-test owner | exclusive |
| `port/tests/{aead_wire,aead_tlv,aead_transport,aead_negotiate,aead_semantics,aead_lease}.rs` | integration owner (merge only) | branches send patches; no concurrent main edits |
| `sys/src/libstd_r9/examples/r9-9p/src/{fcall,serve,tlv}.rs` | P0 userland owner | exclusive |
| `tools/r9term/crates/r9term-proto/src/mux.rs` | P0 userland owner | exclusive |
| `docs/{threat-model,9p2000-aead-improvements-*}.md`, `.planning/{rfc-9p2000-aead,ROADMAP,REQUIREMENTS,STATE}.md`, `HowItWorks.md` | P0 docs owner | exclusive |
| `xtask/src/test9p.rs`, `xtask/src/gate.rs` | integration owner | registration only |

## Integration log

| Commit | Source | Contents | Tests |
|---|---|---|---|
| `f2230594` | baseline | spec/plan/RFC wire alignment baseline | - |
| `915c1e4a` | baseline | P0 shared skeleton modules + version-tail fields | `cargo check -p port --tests` GREEN |
| `07ab2393` | `aead/p0-docs` | P0.11: register resilience program phases 21-30, `AEAD-01`..`AEAD-10`, append-only STATE intake note | `git diff --check` PASS |
| `4f34715f` | `aead/p0-docs` | P0.10: RFC §6.1.1/§6.3.3/Appendix A.1-A.3, dated threat-model P0 section, HowItWorks P0 subsection | `git diff --check` PASS |
| `c8b491c5` | `aead/integration` | Wave 1 skeletons: P1/P3 opcodes/TLV/wire placeholders, RAS and NUMA foundations | host check |
| `b830c778` | `aead/integration` | Wave 1 base: RAS `publish_local_event` skeleton | host check |
| `e6151f7a` | `aead/integration` | publish Wave 1 dashboard and ownership | docs |
| `fc887b83` | `aead/p1-userland` | P1 userland RED pins: r9-9p SACK/NACK/Tack/Rack and r9term tag/TLV codecs | RED |
| `c0abdb58` | `aead/p1-userland` | P1 userland implementation: r9-9p and r9term-proto SACK/NACK and standalone ACK codecs | `aead-wave1-testuser*.log` PASS |
| `da169c6f` | `aead/p1-userland` | r9term tag-zero sealing fix for peer rejection pin | userland PASS |
| `f4e580f1` | `aead/p3-producers` | P3 r9-9p `Tfault_event`/`Rfault_ack` opcodes, OBIN open state and binary status codec | userland PASS |
| `99a5049d` | `aead/p3-producers` | P3 RAS producer hooks: mesh, union, GPU, migration, RK3588 thermal monitor + source tests | source pins |
| `69eae67c` | `aead/p3-producers` | style: allow userland RAS constants in lib builds | style |
| `9bab4624` | `aead/p3-core` | P3 RED gate pins: RAS callbacks, ring overflow, ordered Control, OBIN/binary reads | RED |
| `3e8d91a7` | `aead/p3-core` | P3 implementation: `Tfault_event`/`Rfault_ack`, RAS ring/dedup/idle pump, `devras`, binary `/proc/<pid>/status`, per-open OBIN state | 6/6 P3 gates host PASS |
| `99d547db` | `aead/p4b` | P4B RED gate tests: NUMA local/remote, free, pin/highwater, superpage, fault placement, single-domain | RED |
| `9d6bcd73` | `aead/p4b` | P4B implementation: x86_64 SRAT/SLIT + aarch64 DT discovery, domain-aware `palloc`, fault-domain placement | 6/6 P4B gates host PASS |
| `b22b308e` | `aead/integration` | xtask registration: `aead_ras`, `aead_ras_sources`, `numa_test` (21 legs default/scalar) | test9p harness PASS |
| `960a9e33` | `aead/p1-core` | P1 RED gate pins: 11 reliability/wire contracts, TLV/wire updates | RED |
| `a7d7def2` | `aead/p1-core` | P1 implementation: `reliability.rs`, transport retention/ACK/NACK/timers, rekey drain/cancel, standalone ACK ingress | 11/11 P1 gates host PASS |
| `116c853d` | `aead/integration` | xtask registration: `aead_p1_reliability` (22 legs default/scalar) | `aead-wave1-test9p-1.log` PASS |

### Wave 1 integration and verification (2026-12-23)

- Integrated P1 core `6543a2b6`/`a7d7def2`, P1 userland `fc887b83`/`c0abdb58`, P3 core `9bab4624`/`3e8d91a7`, P3 producers `f4e580f1`/`99a5049d`/`69eae67c`, P4B `99d547db`/`9d6bcd73`; P1/P3 conflict resolution preserved both opcode/TLV sets and server/client callback paths; NACK pending state bounded in `40c7c9ca`.
- Clean verification worktree `/Users/neilskinner/code/r9-wt-aead-wave1-verify` at `116c853d`: `cargo xtask test-9p` PASS twice (44 legs including default/scalar twins; logs `aead-wave1-test9p-1.log`, `aead-wave1-test9p-2.log`); `cargo xtask test-user` PASS (`aead-wave1-testuser-1.log`).
- Focused integration gates: `aead_p1_reliability` 11/11, `aead_ras` 7/7, `aead_ras_sources` 4/4, `numa_test` 7/7, `aead_p0_resilience` 8/8, `aead_wire` 21/21, `aead_pager_test` 7/7.
- Wave1 RFC/threat-model/HowItWorks/planning updates integrated at `6ed4e7cb`..`b0dfabe2`; `UNSAFE-AUDIT.md` unchanged (no new unsafe sites).
- P6B/P4A/P5A/P5B/P6A/P6C not claimed current. Owner `port/src` diff approval/main landing and q35 boot-to-rio golden venue evidence remain outstanding.

## Wave 1 — P1 / P3 / P4B (dispatched 2026-12-23)

Base: `b830c778` (P0 integrated, Wave 1 skeletons committed). Integration HEAD for Wave 1: `116c853d`; Wave 1 RFC/threat-model/HowItWorks and planning status landed on `aead/wave1-docs` (2026-12-23).

| Workstream | Branch / worktree | Owner | Exclusive files | Status |
|---|---|---|---|---|
| P1 Reliable BulkPage core | `aead/p1-core` / `/Users/neilskinner/code/r9-wt-aead-p1-core` | P1 core owner | `port/src/chan/{reliability,transport,msg,tlv,wire}.rs`, `chan.rs`, `devmnt.rs`, `exportfs.rs`, `aead_loop.rs`, `mesh_route.rs`, P1 tests | DONE on `aead/integration` (commits `960a9e33`, `a7d7def2`, `116c853d`; 11/11 P1 gates host PASS default + scalar; owner port diff approval/main landing pending; q35 venue evidence outstanding) |
| P1 userland ACK codecs | `aead/p1-userland` / `/Users/neilskinner/code/r9-wt-aead-p1-userland` | P1 userland owner | r9-9p `fcall/serve/tlv.rs`, r9term-proto `mux.rs` | DONE on `aead/integration` (commits `fc887b83`, `c0abdb58`, `da169c6f`; userland tests PASS) |
| P3 RAS core + binary devices | `aead/p3-core` / `/Users/neilskinner/code/r9-wt-aead-p3-core` | P3 core owner | `port/src/ras.rs`, new `devras.rs`, `devmnt/exportfs/aead_loop/lease/namec/devproc`, P3 opcode additions, P3 tests | DONE on `aead/integration` (commits `9bab4624`, `3e8d91a7`; 6/6 P3 gates host PASS default + scalar; owner port diff approval/main landing pending; q35 venue evidence outstanding) |
| P3 RAS producers + userland | `aead/p3-producers` / `/Users/neilskinner/code/r9-wt-aead-p3-producers` | P3 producer owner | r9-9p `fcall/serve/tlv.rs`, `devgpu/proc_mig/mesh/union`, `drivers/src/soc/rk3588_thermal_fan.rs`, P3 source tests | DONE on `aead/integration` (commits `f4e580f1`, `99a5049d`, `69eae67c`; source pins PASS; no live hardware validation claim) |
| P4B NUMA allocation | `aead/p4b` / `/Users/neilskinner/code/r9-wt-aead-p4b` | P4B owner | `port/src/{numa,palloc,pager_bridge}.rs`, x86_64/aarch64 ACPI/DT/VM/fault paths, NUMA tests | DONE on `aead/integration` (commits `99d547db`, `9d6bcd73`; 6/6 P4B gates host PASS default + scalar; no wire feature bit; owner port diff approval/main landing pending; q35 venue evidence outstanding) |

Shared-file rule: P1-core and P3-core both overlap `devmnt/exportfs/aead_loop/chan/{msg,tlv,wire}` in separate worktrees; the orchestrator is the sole integration owner and merged P1 first, then resolved P3 additively. P3 producers call `port::ras::publish_local_event(event: RasEvent) -> bool`; P3 core replaces the skeleton implementation. P4B has no shared port/src overlap with P1/P3.

### Wave 1 gate status (P1 11/11, P3 6/6, P4B 6/6 — all host PASS, default + scalar)

- [x] P1: `aead_transport_stage1_verified_nack_and_cum_ack`
- [x] P1: `aead_transport_retransmit_exact_bytes_and_sequence_floor`
- [x] P1: `aead_transport_sack_sentinel_and_retirement_arithmetic`
- [x] P1: `aead_transport_standalone_ack_metadata_no_loop`
- [x] P1: `aead_transport_duplicate_valid_frame_refreshes_ack_without_redispatch`
- [x] P1: `aead_transport_retained_byte_and_sequence_backpressure`
- [x] P1: `aead_transport_rekey_drains_client_and_server_bulk_directions`
- [x] P1: `aead_transport_rekey_cancel_valid_in_either_direction_before_cutover`
- [x] P1: `aead_transport_rekey_marker_cancel_crossing_fails_closed`
- [x] P1: `aead_transport_rekey_never_resumes_cutover_generation`
- [x] P1: `aead_transport_tlv_overhead_never_exceeds_msize`
- [x] P3: `aead_control_proactive_fault_callback_delivers_ras`
- [x] P3: `aead_control_ras_ack_correlation_never_mutates_lease`
- [x] P3: `aead_control_ras_duplicate_ack_without_reenqueue`
- [x] P3: `aead_control_ras_ring_overflow_accounting`
- [x] P3: `aead_control_concurrent_producers_preserve_sequence_write_order`
- [x] P3: `aead_obinary_ras_and_proc_reject_unaligned_or_truncated_reads`
- [x] P4B: `numa_local_allocation_and_remote_fallback`
- [x] P4B: `numa_free_returns_to_origin_domain`
- [x] P4B: `numa_pin_highwater_eviction_and_zeroing_preserved`
- [x] P4B: `numa_superpage_never_spans_domains`
- [x] P4B: `numa_out_of_place_fault_frame_is_fault_local`
- [x] P4B: `numa_single_domain_fallback_is_unchanged`

### Wave 1 verification

| Check | Run 1 | Run 2 | Notes |
|---|---|---|---|
| `cargo xtask test-9p` | PASS (`/Users/neilskinner/code/r9/target/aead-wave1-test9p-1.log`, 44 legs / 22 default+scalar pairs) | host verification handoff green | P1/P3/P4B gate targets registered in `xtask/src/test9p.rs` (`aead_p1_reliability`, `aead_ras`, `aead_ras_sources`, `numa_test`) |
| `cargo xtask test-user` | PASS (`aead-wave1-testuser.log`, `aead-wave1-testuser2.log`) | host verification handoff green | r9-9p/r9term codecs and tests |
| `git diff --check` | PASS | PASS | docs landing on `aead/wave1-docs`; no new unsafe sites/modules in P1/P3/P4B diffs |
| q35 boot-to-rio golden | GATE-VENUE/not run | GATE-VENUE/not run | QEMU venue evidence outstanding |

**Wave 1 status note.** P1 (Phase 22), P3 (Phase 24), and P4B (Phase 26) are complete on `aead/integration` 2026-12-23 with host gates green and default/legacy behavior unchanged (P1/P3 feature bits remain default-disabled behind explicit policy, `IMPLEMENTED_FEATURES = 0`; P4B has no wire bit). Owner `port/src` diff approval and `main` landing are pending; q35 boot-to-rio venue evidence is outstanding. Docs: RFC §§4.3/4.4/4.5.1/4.5.2/6.1.2/6.1.3/6.3.5/6.3.6/6.3.7/9.2.1 + Appendix A.1-A.3, `docs/threat-model.md` §9, `HowItWorks.md` Wave 1 subsections.


## Wave 2 — P2 / P4A / P5A (integrated 2026-12-23)

Base: `40c7c9ca` (Wave 1 integrated, P1/P3 gates green twice; P0/P1/P3/P4B docs landed). Wave 2 integration HEAD: `2c664f1c` (`aead/integration`).

| Workstream | Branch / worktree | Owner | Exclusive files | Status |
|---|---|---|---|---|---|
| P2 BulkPage multipath | `aead/p2-core` / `/Users/neilskinner/code/r9-wt-aead-p2-core` | P2 owner | `mesh_route.rs`, `chan/reliability.rs`, `devmnt/exportfs/aead_loop/union/mesh` route integration, `aead_p2_multipath.rs` | DONE on `aead/integration` (commits `478198ac`, `234c4aa7`, `dbad09d6`, `c4286256`, `2c664f1c`; 5/5 P2 gates plus integration/unit pins host PASS default + scalar; `FEAT_MULTIPATH` default-disabled/explicit policy; owner port diff approval/main landing pending; q35 venue evidence outstanding) |
| P4A pager integrity core | `aead/p4a-core` / `/Users/neilskinner/code/r9-wt-aead-p4a-core` | P4A core owner | `ds/src/aead_pager.rs`, `pager_bridge.rs`, `chan/{tlv,wire,msg}.rs`, `devmnt/exportfs/aead_loop/segments`, `kproc`, x86_64/aarch64 fault/exec, `aead_p4a_pager.rs` | DONE on `aead/integration` (commits `a48b6644`, `e954bf35`, `73b5ee5d`, `2c664f1c`; 7/7 P4A gates plus scope pin host PASS default + scalar; `FEAT_PAGE_MANIFEST` default-disabled/explicit policy; mount-specific `PageRefetcher` registration remains policy integration, arch recovery fails closed with `MemoryIntegrityMismatch` when no provider is installed; owner port diff approval/main landing pending; q35 venue evidence outstanding) |
| P4A userland manifest codec | `aead/p4a-userland` / `/Users/neilskinner/code/r9-wt-aead-p4a-userland` | P4A userland owner | r9-9p `tlv.rs`, `port/tests/aead_tlv.rs` | DONE on `aead/integration` (commits `ec6b7d7d`, `7b023f97`, `bdf3f20f`, `a48b6644`; codec/msize parity PASS) |
| P5A lease fencing/durable sync core | `aead/p5a-core` / `/Users/neilskinner/code/r9-wt-aead-p5a-core` | P5A core owner | `lease.rs`, `devmnt/exportfs/aead_loop`, `chan/{msg,wire,tlv}.rs`, `ras.rs` hook, `aead_p5a_lease.rs` | DONE on `aead/integration` (commits `3eb78d00`, `609768d4`, `b8fa51d6`, `2c664f1c`; 5/5 P5A gates host PASS default + scalar; `FEAT_BURST_FENCED_WRITES` default-disabled/explicit policy; P5B NVMe burst journal/asynchronous completion not implemented; owner port diff approval/main landing pending; q35 venue evidence outstanding) |
| P5A userland fence/Tsync codecs | `aead/p5a-userland` / `/Users/neilskinner/code/r9-wt-aead-p5a-userland` | P5A userland owner | r9-9p `fcall/serve/tlv.rs` | DONE on `aead/integration` (commits `ce347b5d`, `da90bd06`, `b8fa51d6`; codec/validation hooks PASS) |

P2, P4A, and P5A shared `devmnt.rs`, `exportfs.rs`, `aead_loop.rs`, and `chan/{tlv,wire}.rs` only in separate worktrees; the orchestrator merged them additively as sole integration owner. P2/P4A/P5A integration commits landed on `aead/integration` through `2c664f1c`; P4B remains integrated and verified in parallel.

### Wave 2 gate status (P2 5/5 + integration pins, P4A 7/7 + scope pin, P5A 5/5 — all host PASS, default + scalar)

- [x] P2: `aead_transport_multipath_striping_and_route_failover`
- [x] P2: `aead_transport_multipath_one_outstanding_per_stream`
- [x] P2: `aead_transport_route_failover_replays_identical_inner_packet`
- [x] P2: `aead_transport_path_epoch_changes_only_on_rekey`
- [x] P2: `aead_transport_multipath_respects_global_replay_and_byte_windows`
- [x] P2 support/integration: `aead_p2_main_integration_multipath_eight_streams`, `aead_p2_concurrent_client_and_exportfs_fixtures`, `aead_p2_route_health_updates_mesh_replica_health_without_reclaim`, `aead_transport_multipath_vertical_tracer_two_streams`
- [x] P4A: `aead_pager_catches_post_ingress_dram_bit_flip`
- [x] P4A: `aead_pager_manifest_rejects_wrong_identity_index_or_valid_len`
- [x] P4A: `aead_pager_short_tail_digest_covers_canonical_zero_suffix`
- [x] P4A: `aead_pager_worker_refetch_runs_outside_trap_context`
- [x] P4A: `aead_pager_corrupted_ticket_cannot_retry_unchanged`
- [x] P4A: `aead_pager_retiring_generation_mismatch_fails_closed`
- [x] P4A: `aead_pager_manifest_overhead_never_exceeds_msize`
- [x] P4A scope: `p4a_scope_excludes_sparse_lz4_and_migration`
- [x] P5A: `aead_lease_exclusive_grant_and_revoke_roundtrip`
- [x] P5A: `aead_lease_ack_validates_tag_kind_qid_generation_and_status`
- [x] P5A: `aead_lease_fenced_write_rejects_stale_client_or_generation`
- [x] P5A: `aead_tsync_success_means_exportvfs_durable_commit`
- [x] P5A: `aead_lease_revoke_timeout_never_emits_false_success`

### Wave 2 verification

| Check | Run 1 | Run 2 | Notes |
|---|---|---|---|
| `cargo xtask test-9p` | PASS (`/Users/neilskinner/code/r9/target/aead-wave2-test9p-1.log`, 50 legs / 25 default+scalar pairs) | PASS (`/Users/neilskinner/code/r9/target/aead-wave2-test9p-2.log`, clean `r9-wt-aead-wave2-verify` worktree at `2c664f1c`) | Includes `aead_p2_multipath` 9/9, `aead_p4a_pager` 8/8, `aead_p5a_lease` 5/5 in both backends; zero failures |
| `cargo xtask test-user` | PASS (`/Users/neilskinner/code/r9/target/aead-wave2-testuser-1.log`, clean `r9-wt-aead-wave2-verify` worktree at `2c664f1c`) | PASS (`/Users/neilskinner/code/r9/target/aead-wave2-testuser-2.log`, same worktree) | r9-9p/r9term codecs and tests; zero failures |
| `git diff --check` | PASS | PASS | docs landing on `aead/wave2-docs`; no new unsafe sites/modules in Wave2 diffs (UNSAFE-AUDIT unchanged) |
| q35 boot-to-rio golden | GATE-VENUE/not run | GATE-VENUE/not run | QEMU venue evidence outstanding |

**Wave 2 status note.** P2 (Phase 23), P4A (Phase 25), and P5A (Phase 27) are complete on `aead/integration` 2026-12-23 with host gates green and default/legacy behavior unchanged (P2/P4A/P5A feature bits remain default-disabled behind explicit policy, `IMPLEMENTED_FEATURES = 0`). Owner `port/src` diff approval and `main` landing are pending; q35 boot-to-rio venue evidence is outstanding. Honest limits: P4A mount-specific `PageRefetcher` registration remains policy integration and architecture recovery fails closed with `MemoryIntegrityMismatch` when no provider is installed (direct-frame integration via `aead_loop`/`pager_bridge` APIs); P5A has no persistent journal/asynchronous local completion (P5B remains Phase 28 work), synchronous writes remain legacy/synchronous, and failed-close retention is local in-memory handle/dirty state. P5B/P6A/P6C remain planned and P6B remains future work. Docs: RFC §§4.1/4.5.3/4.5.4/5.2.1/6.1.4/6.2.2/6.3.2/6.3.3/6.3.8/9.1.1 + Appendix A.1-A.3, `docs/threat-model.md` §10, `HowItWorks.md` Wave 2 subsections.

### Wave 2 integration log

| Commit | Source | Contents | Tests |
|---|---|---|---|
| `ce347b5d` | `aead/p5a-userland` | P5A userland RED pins: r9-9p Tsync/Rsync and lease fence codecs | RED |
| `da90bd06` | `aead/p5a-userland` | P5A userland implementation: Tsync/Rsync, fence TLV, validation hooks | userland PASS |
| `ec6b7d7d` | `aead/p4a-userland` | P4A userland RED pins: r9-9p page-manifest TLV codec | RED |
| `7b023f97` | `aead/p4a-userland` | P4A userland implementation: page-manifest TLV and 328-byte accounting | userland PASS |
| `bdf3f20f` | `aead/p4a-userland` | P4A userland helper API alignment | userland PASS |
| `a48b6644` | `aead/p4a-userland` | P4A port TLV and advisory-skip pins (bit 9 typed, bits 10/11 skipped) | `aead_tlv` PASS |
| `478198ac` | `aead/p2-core` | P2 RED BulkPage multipath gate pins and route fixtures | RED |
| `234c4aa7` | `aead/p2-core` | P2 four-route mesh table, rekey-only `path_epoch_le`, local `route_epoch` | P2 pins |
| `dbad09d6` | `aead/p2-core` | P2 route health integration with soft-mount/union/mesh replica state | P2 pins |
| `c4286256` | `aead/p2-core` | P2 route-aware BulkPage adapters, one-outstanding tracking, failover fixtures | 5/5 P2 gates host PASS |
| `e954bf35` | `aead/p4a-core` | P4A RED pager integrity/recovery gate pins | RED |
| `73b5ee5d` | `aead/p4a-core` | P4A implementation: manifests, sidecars, digest verification, quarantine, out-of-trap recovery, retiring-gen fail-closed | 7/7 P4A gates + scope pin host PASS |
| `b8fa51d6` | `aead/p5a-core` | r9-9p unassigned advisory-bit fence ordering pin | userland PASS |
| `3eb78d00` | `aead/p5a-core` | P5A RED lease correctness and durable sync gate pins | RED |
| `609768d4` | `aead/p5a-core` | P5A implementation: lease grant/revoke/downgrade, fence TLV, Tsync/ExportVfs::sync, dirty/close/revoke barriers, sticky/RAS kind-5 | 5/5 P5A gates host PASS |
| `2c664f1c` | `aead/integration` | xtask registration: `aead_p2_multipath`, `aead_p4a_pager`, `aead_p5a_lease` (50 legs default/scalar) | host verification |
| `e17e0fd5` | `aead/wave2-docs` | P2 RFC §4.1/§6.3.2, Appendix A, HowItWorks | docs |
| `cd4b0110` | `aead/wave2-docs` | P4A RFC §§4.5.3/5.2.1/6.2.2/9.1.1, Appendix A, HowItWorks | docs |
| `9eb0ad2e` | `aead/wave2-docs` | P5A RFC §§4.5.4/6.1.4/6.3.3/6.3.8, Appendix A, HowItWorks | docs |
| `58a47e30` | `aead/wave2-docs` | Threat model §10 Wave 2 protections and RFC source update | docs |
| `488d7d1a` | `aead/wave2-docs` | Clarify P2 route seeding scope, P4A retiring-key cleanup, and r9-9p fence validation scope | docs |

## Wave 3 — P5B NVMe burst journal and asynchronous drain (integrated 2026-12-23)

Base: `4b4e3fbb` (Wave 2 docs landed on `aead/integration`; P0/P1/P2/P3/P4A/P4B/P5A complete and verified). Wave 3 integration HEAD: `e5e0aa49` (`aead/integration`).

| Workstream | Branch / worktree | Owner | Exclusive files | Status |
|---|---|---|---|---|
| P5B burst journal and asynchronous drain core | `aead/p5b-core` / `/Users/neilskinner/code/r9-wt-aead-p5b-core` | P5B core owner | `port/src/{burst,devmnt,lease,kproc,swap_blk,devsd,aead_loop}.rs`, `drivers/src/storage/nvme.rs`, `port/tests/aead_p5b_burst.rs` | DONE on `aead/integration` (commits `cd84baab` RED pins, `088d3164` implementation, `e5e0aa49` xtask registration; 8/8 P5B gates plus vertical tracer host PASS default + scalar; `FEAT_BURST_FENCED_WRITES` default-disabled/explicit policy; `MNT_BURST_BUFFER` programmatic via `Mnt::set_mount_flags`/`attach_burst_buffer`, not namec mount flags; recovery is privileged API not `#` device; `Tstream` remains synchronous; owner port diff approval/main landing pending; q35 and real hardware `#S`/NVMe power-cut venue evidence outstanding) |

P5B builds additively on P5A's `FEAT_BURST_FENCED_WRITES` wiring (fence TLV, `Tsync`/`Rsync`, lease grants, dirty-close/revoke barriers, sticky errors and RAS kind-5); no new wire opcode/TLV is added by P5B. Existing P5A lease and barrier paths remain intact without an attached burst journal, and legacy/default behavior is unchanged (`IMPLEMENTED_FEATURES = 0`, default mount/server policies zero). The new `port/src/burst.rs` module is `#[forbid(unsafe_code)]`; `#S` exposes FLUSH only and owns no journal semantics; NVMe reuses synchronous `write_fua` (`RW_FUA`) and `flush`.

### Wave 3 gate status (P5B 8/8 + vertical tracer — host PASS, default + scalar)

- [x] `aead_lease_burst_buffer_flushes_before_revoke_ack`
- [x] `aead_burst_rwrite_waits_for_persistent_local_commit`
- [x] `aead_burst_stale_generation_never_overwrites_new_owner`
- [x] `aead_burst_revoke_timeout_quarantines_without_false_ack`
- [x] `aead_burst_crash_recovers_or_quarantines_every_committed_record`
- [x] `aead_burst_overlapping_writes_preserve_order`
- [x] `aead_burst_sync_close_and_ras_surface_sticky_errors`
- [x] `aead_burst_capacity_and_backpressure_are_bounded`
- [x] supporting vertical tracer: `aead_burst_vertical_tracer_journal_drain_recovery_stale`

### Wave 3 verification

| Check | Run 1 | Run 2 | Notes |
|---|---|---|---|
| `cargo xtask test-9p` | PASS (`/Users/neilskinner/code/r9/target/aead-wave3-test9p-1.log`, 52 legs / 26 default+scalar pairs) | PASS (`/Users/neilskinner/code/r9/target/aead-wave3-test9p-2.log`, clean `r9-wt-aead-wave3-verify` worktree at `e5e0aa49`) | Includes `aead_p5b_burst` 9/9 (eight gates + vertical tracer) in both backends; zero failures |
| `git diff --check` | PASS | PASS | docs landing on `aead/wave3-docs`; no new unsafe sites/modules in P5B diffs (UNSAFE-AUDIT unchanged; new `burst.rs` forbids unsafe) |
| q35 boot-to-rio golden | GATE-VENUE/not run | GATE-VENUE/not run | QEMU venue evidence outstanding |
| real hardware `#S`/NVMe power-cut | GATE-VENUE/not run | GATE-VENUE/not run | Host fault-injecting `SimDisk`/`RamSwapDisk` models pass; hardware flush/FUA ordering and hard power-cut venue outstanding |

**Wave 3 status note.** P5B (Phase 28) is complete on `aead/integration` 2026-12-23 with host gates green and default/legacy behavior unchanged. `FEAT_BURST_FENCED_WRITES` remains default-disabled behind explicit policy (`IMPLEMENTED_FEATURES = 0`); local journaled `Rwrite` completion additionally requires programmatic `MNT_BURST_BUFFER` + attached `BurstBuffer` + valid ExclusiveWrite lease and applies to `Mnt::write` (`Tstream` writes remain synchronous). Owner `port/src` diff approval and `main` landing are pending; q35 boot-to-rio venue evidence and a real hardware `#S`/NVMe power-cut venue run (GATE-VENUE) are outstanding. Honest limits: `MNT_BURST_BUFFER` is not yet wired through `namec` `mount(2)` flags; recovery is a privileged Rust API (`RecoveryInterface`/`Mnt::burst_recovery_interface`), not a `#` device; the `kproc` drain worker entry is spawned through `kproc::spawn_burst_drain_worker` rather than automatically at boot; `#S` exposes FLUSH without journal semantics. P6A/P6C remain planned/next (Wave 4) and are not claimed current; P6B remains future work. Docs: RFC §7.2/§11.5 and Appendix A.1-A.3, `docs/threat-model.md` §11, `HowItWorks.md` Wave 3 subsection.

### Wave 3 integration log

| Commit | Source | Contents | Tests |
|---|---|---|---|
| `cd84baab` | `aead/p5b-core` | P5B RED gate pins: burst journal format/commit/recovery, flush/FUA, stale generation, revoke timeout/quarantine/recovery proof, overlapping order, sticky barriers, bounded capacity | RED |
| `088d3164` | `aead/p5b-core` | P5B implementation: `burst.rs` journal/drain/recovery interface, `swap_blk`/`devsd`/`nvme` flush+FUA, `devmnt` burst local commit/barriers/sticky/quarantine/worker target, `LeaseRecoveryAuthority`, kproc worker, xtask-facing test updates | 8/8 P5B gates + vertical tracer host PASS |
| `e5e0aa49` | `aead/integration` | xtask registration: `aead_p5b_burst` (52 legs default/scalar) | `aead-wave3-test9p-1.log`, `aead-wave3-test9p-2.log` PASS |
| `8fd71498` | `aead/wave3-docs` | P5B RFC §7.2/§11.5 + Appendix A.1-A.3, threat model §11, HowItWorks Wave 3 subsection | docs |

## Wave 4 — P6A / P6C (integrated 2026-12-23)

Base: `cf60622d` (Wave 3 docs landed; P0–P5B complete and verified). Wave 4 integration HEAD: `c3d838a8` (`aead/integration`).

| Workstream | Branch / worktree | Owner | Exclusive files | Status |
|---|---|---|---|---|
| P6A rank-private checkpoint sharding | `aead/p6a` / `/Users/neilskinner/code/r9-wt-aead-p6a` | P6A owner | `port/src/{union,namec,pgrp,devmnt,exportfs,aead_loop}.rs`, `port/tests/aead_p6a_sharding.rs` | DONE on `aead/integration` (commits `5f748399` RED pins, `50e2f638` implementation, `c3d838a8` xtask registration; 4/4 P6A gates host PASS default + scalar; no wire feature bit/opcode/TLV; mount options programmatic via `Pgrp::bind_with_options`/`set_checkpoint_config`, not `mount(2)` flags; in-process multi-target harness only; owner port diff approval/main landing pending; q35/multi-QEMU venue GATE-VENUE outstanding) |
| P6C I/O forwarding aggregation | `aead/p6c` / `/Users/neilskinner/code/r9-wt-aead-p6c` | P6C owner | `port/src/{forward,exportfs,chan/transport,lib}.rs`, `port/tests/aead_p6c_forward.rs` | DONE on `aead/integration` (commits `9746c32e` RED pins, `c56a607c` implementation, `c3d838a8` xtask registration; 5/5 P6C gates plus supporting tracer/revoke-barrier/restart pins host PASS default + scalar; reuses negotiated `FEAT_BURST_FENCED_WRITES` default-disabled/explicit proxy; no new wire feature/opcode/TLV; in-process real `ExportSession`/sealed `Session` fixtures only; owner port diff approval/main landing pending; two-node forwarding venue GATE-VENUE outstanding) |

P6A adds no wire feature bit, opcode, or TLV and is selected only by explicit checkpoint mount policy; unconfigured mounts keep legacy first-eligible-`MCREATE` union behavior and no segment renaming. P6C adds `port/src/forward.rs` (`#[forbid(unsafe_code)]`) and additive `ExportVfs::{on_lease_fence, sync_fenced}` hooks; it adds no new wire feature/opcode/TLV and requires explicit proxy construction over an authenticated upstream session with negotiated `FEAT_BURST_FENCED_WRITES`. P6B (future shared-file reconstruction) remains intentionally unplanned and requires a separately locked manifest specification; it is not claimed implemented and is not part of Wave 4.

### Wave 4 gate status (P6A 4/4, P6C 5/5 + supporting pins — host PASS, default + scalar)

- [x] P6A: `aead_checkpoint_rank_private_shard_mapping`
- [x] P6A: `aead_checkpoint_create_then_stream_preserves_compound_contract`
- [x] P6A: `aead_checkpoint_never_merges_same_name_file_contents`
- [x] P6A: `aead_checkpoint_degraded_selected_layer_fails_cleanly`
- [x] P6C: `aead_forwarding_preserves_principal_and_overlap_order`
- [x] P6C: `aead_forwarding_queue_and_backpressure_are_bounded`
- [x] P6C: `aead_forwarding_tsync_waits_for_upstream_durable_commit`
- [x] P6C: `aead_forwarding_stale_generation_is_rejected`
- [x] P6C: `aead_forwarding_failure_never_returns_false_success`
- [x] P6C supporting: `aead_forwarding_vertical_tracer_write_tsync_upstream_durable_commit`
- [x] P6C supporting: `aead_forwarding_revoke_barrier_drains_and_syncs_before_ack`
- [x] P6C supporting: `aead_forwarding_proxy_restart_preserves_identity_and_ordering`

### Wave 4 verification

| Check | Run 1 | Run 2 | Notes |
|---|---|---|---|
| `aead_p6a_sharding` (default + scalar) | PASS (`/Users/neilskinner/code/r9/target/aead-wave4-docs-p6-tests.log`) | PASS (`/Users/neilskinner/code/r9/target/aead-wave4-docs-p6-tests-run2.log`) | `port/tests/aead_p6a_sharding.rs` 4/4 gates in default and scalar backends (two runs) |
| `aead_p6c_forward` (default + scalar) | PASS (`/Users/neilskinner/code/r9/target/aead-wave4-docs-p6-tests.log`) | PASS (`/Users/neilskinner/code/r9/target/aead-wave4-docs-p6-tests-run2.log`) | `port/tests/aead_p6c_forward.rs` 8/8 (five gates + vertical tracer/revoke-barrier/restart pins) in default and scalar backends (two runs) |
| P6A/P6C xtask registration | PASS (`c3d838a8`) | - | `aead_p6a_sharding`, `aead_p6c_forward` registered in `xtask/src/test9p.rs` (56 legs total with default/scalar twins); `cargo xtask gate --full` wiring unchanged / no new gate target required |
| full clean-worktree `cargo xtask test-9p` | PASS (`/Users/neilskinner/code/r9/target/aead-final-test9p-1.log`, 56 legs / 28 default+scalar pairs, clean `r9-wt-aead-final-verify` at `c3d838a8`) | PASS (`/Users/neilskinner/code/r9/target/aead-final-test9p-2.log`) | Both runs exit 0; includes P6A 4/4 and P6C 8/8 in default+scalar backends |
| `cargo xtask check` / `clippy` | PASS (`aead-final-check.log`, `aead-final-clippy.log`) | - | Final integration at `069dffdd`; clippy exit 0 |
| `cargo xtask test-user` | PASS (`aead-final-testuser-1.log`) | PASS (`aead-final-testuser-2.log`) | Clean final-verify worktree at `069dffdd` |
| full `cargo xtask test` | PASS (`aead-final-fulltest.log`) | - | Final clean-worktree host + test-9p + test-user + docs suite exit 0 |
| `git diff --check` | PASS | PASS | docs landing on `aead/wave4-docs`; no new unsafe sites/modules in P6A/P6C diffs (UNSAFE-AUDIT unchanged; new `forward.rs` forbids unsafe) |
| q35 boot-to-rio golden | GATE-VENUE/not run | GATE-VENUE/not run | QEMU venue evidence outstanding |
| real multi-QEMU checkpoint venue (P6A) | GATE-VENUE/not run | GATE-VENUE/not run | In-process multi-target host harness passes; venue outstanding |
| real two-node forwarding + proxy-process wire restart (P6C) | GATE-VENUE/not run | GATE-VENUE/not run | In-process real `ExportSession`/sealed `Session` host fixtures pass; venue outstanding |

**Wave 4 status note.** P6A (Phase 29) and P6C (Phase 30) are complete on `aead/integration` 2026-12-23 with host gates green and default/legacy behavior unchanged (`IMPLEMENTED_FEATURES = 0`, default policies zero; P6A mount policy programmatic; P6C reuses `FEAT_BURST_FENCED_WRITES` behind explicit proxy construction). Honest limits: P6A mount options are not yet wired through architecture `mount(2)` syscall flags and use an in-process multi-target harness; P6C host gates use in-process real `ExportSession`/sealed `Session` fixtures and there is no real two-node forwarding or on-wire proxy-process crash/restart test (GATE-VENUE outstanding); P6C adds no P6B shared-file reconstruction, metadata multipath, pager prefetch, or fake asynchronous success. Owner `port/src` diff approval and `main` landing are pending; all venue gate evidence remains outstanding. Docs: RFC §7.1/§8.1/§8.2/§11.6/§11.7 and Appendix A.1-A.3, `docs/threat-model.md` §12, `HowItWorks.md` Wave 4 subsections, `UNSAFE-AUDIT.md` unchanged.

### Wave 4 integration log

| Commit | Source | Contents | Tests |
|---|---|---|---|
| `9746c32e` | `aead/p6c` | P6C RED gate pins: principal/capability isolation, overlap order/coalescing, bounded queues, Tsync durability, stale generation/fence, sticky failures, revoke barrier, restart/reconnect | RED |
| `c56a607c` | `aead/p6c` | P6C implementation: `forward.rs` upstream `ExportVfs` adapter + bounded aggregation proxy, `ExportVfs::{on_lease_fence, sync_fenced}` hooks, authenticated identity accessors | 5/5 P6C gates + supporting pins host PASS |
| `5f748399` | `aead/p6a` | P6A RED gate pins: rank-private mapping, compound create-then-stream contract, no same-name content merge, degraded selected layer refusal | RED |
| `50e2f638` | `aead/p6a` | P6A implementation: `CheckpointMountConfig` validation/options parser + BLAKE3 selection, run/rank segment names, `namec` selected-layer walk/create, `Pgrp` option/config plumbing, compound walk-create/lease handling, degraded layer refusal | 4/4 P6A gates host PASS |
| `c3d838a8` | `aead/integration` | xtask registration: `aead_p6a_sharding`, `aead_p6c_forward` (56 legs default/scalar) | host verification |
| docs landing | `aead/wave4-docs` | P6A/P6C RFC §7.1/§8.1/§8.2/§11.6/§11.7 + Appendix A.1-A.3, threat model §12 Wave 4, HowItWorks Wave 4 subsections, planning status/STATE final record | docs |

## Program completion summary (2026-12-23)

- **Completed on `aead/integration` (not `main`):** all program phases P0–P6C — Phase 21 (P0 Common Protocol Foundations, `AEAD-01`), Phase 22 (P1 Reliable Datagram BulkPage, `AEAD-02`), Phase 23 (P2 BulkPage Multipath Scheduling and Failover, `AEAD-03`), Phase 24 (P3 RAS Callbacks and Binary Producers, `AEAD-04`), Phase 25 (P4A Pager Integrity Manifests and Recovery, `AEAD-05`), Phase 26 (P4B NUMA-Local Allocation, `AEAD-06`), Phase 27 (P5A Lease Correctness and Durable Sync, `AEAD-07`), Phase 28 (P5B NVMe Burst Journal and Asynchronous Drain, `AEAD-08`), Phase 29 (P6A Rank-Private Checkpoint Sharding, `AEAD-09`), and Phase 30 (P6C I/O Forwarding Aggregation, `AEAD-10`). Host gates for every phase are green with default + scalar crypto backends; legacy/default behavior remains unchanged (`IMPLEMENTED_FEATURES = 0`, default mount/server policies zero).
- **Explicitly future:** P6B shared-file reconstruction is not implemented and has no GSD phase or requirement ID. It requires a separately locked manifest specification covering logical-to-physical byte-range mapping, manifest versioning/authority/crash consistency/snapshot semantics, concurrent rank publication, read assembly/short reads/holes/degraded shards, lease/generation and burst-buffer interaction, and partial-publication recovery. Roaring name filters and deterministic union hashing are not substitutes.
- **Final verification (2026-12-23):** clean worktree `/Users/neilskinner/code/r9-wt-aead-final-verify` at `069dffdd`: `cargo xtask test-9p` PASS twice (56 legs, logs `aead-final-test9p-1.log`, `aead-final-test9p-2.log`), `cargo xtask test-user` PASS twice (`aead-final-testuser-1.log`, `aead-final-testuser-2.log`), `cargo xtask check` PASS (`aead-final-check.log`), `cargo xtask clippy` PASS (`aead-final-clippy.log`), full `cargo xtask test` PASS (`aead-final-fulltest.log`), `git diff --check` PASS. Cumulative owner review diff: `/Users/neilskinner/code/r9/target/aead-cumulative-port.patch`.
- **Owner and venue-only outstanding items:** owner `port/src` cumulative diff approval and `main` landing (not pushed); q35 boot-to-rio golden gate venue evidence for the program (GATE-VENUE); P4B firmware-topology venue evidence beyond synthetic ACPI/DT fixtures; P5B real hardware `#S`/NVMe power-cut venue run (host fault-injecting models only; GATE-VENUE); P6A real multi-QEMU checkpoint venue (in-process multi-target harness only; GATE-VENUE); P6C real two-node forwarding and on-wire proxy-process crash/restart venue (in-process real `ExportSession`/sealed `Session` fixtures only; GATE-VENUE).
- **Policy/integration limits carried forward (not new venue gates):** P6A checkpoint options are programmatic via `Pgrp::bind_with_options`/`set_checkpoint_config` and not yet wired through architecture `mount(2)` syscall flags; P5B `MNT_BURST_BUFFER` is programmatic (`Mnt::set_mount_flags`/`attach_burst_buffer`) and recovery is API-only; P4A mount-specific `PageRefetcher` registration remains policy integration; P6C adds no metadata multipath, asynchronous pager prefetch, or P6B reconstruction, and claims no `AuthoritativeCommit`.
