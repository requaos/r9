# 9P2000.aead Resilience Program — Live Execution Dashboard

**Integration branch:** `aead/integration`  
**Integration worktree:** `/Users/neilskinner/code/r9-wt-aead-integration`  
**Baseline:** `f2230594` (spec/plan baseline) + `915c1e4a` (P0 shared skeletons)  
**Owner approvals required:** cumulative `port/src` diff at each phase stop; no push without explicit approval; new unsafe-holding module approval.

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

**Execution intake mapping (P0.11, 2026-12-23):** local labels map to new GSD phases P0 -> 21, P1 -> 22, P2 -> 23, P3 -> 24, P4A -> 25, P4B -> 26, P5A -> 27, P5B -> 28, P6A -> 29, P6C -> 30; P6B is future work requiring a separately locked manifest specification (no phase/requirement ID yet). Requirement IDs `AEAD-01`..`AEAD-10` are registered in `.planning/REQUIREMENTS.md` with traceability rows, and all phase gate names from the implementation plan are listed under Phases 21-30 in `.planning/ROADMAP.md`. Phase 21 (P0) is in progress; all other new phases are Planned.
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
| `cargo xtask test` | pending full run | - | host pieces verified; full suite queued |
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
