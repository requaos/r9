# 9P2000.aead Resilience Program — Live Execution Dashboard

**Integration branch:** `aead/integration`  
**Integration worktree:** `/Users/neilskinner/code/r9-wt-aead-integration`  
**Baseline:** `f2230594` (spec/plan baseline) + `915c1e4a` (P0 shared skeletons)  
**Owner approvals required:** cumulative `port/src` diff at each phase stop; no push without explicit approval; new unsafe-holding module approval.

## P0 — Common protocol foundations

| Task | Status | Worktree / branch | Owner | Files | RED | GREEN | Notes |
|---|---|---|---|---|---|---|---|
| P0.1 Lease callback exact lengths | TODO | `aead/p0-userland`, `aead/p0-integration` | wire agent + integration owner | `port/src/chan/msg.rs`, `lease.rs`, `aead_wire.rs`, r9-9p `fcall.rs` | - | - | checked `num_blocks * 8`, trailing/truncated rejection |
| P0.2 Version feature tails + negotiation | TODO | `aead/p0-negotiation`, `aead/p0-userland` | negotiation owner | `port/src/{devmnt,exportfs,aead_loop,exportfs/segments}.rs`, r9-9p, r9term | - | - | locked tails 0/4 and 0/2/6; one legacy retry; transcript |
| P0.3 Feature-mask type + policy API | DONE (skeleton) / TODO integration | `aead/p0-integration` | integration owner | `port/src/features.rs`, `devmnt`, `exportfs` | - | - | `IMPLEMENTED_FEATURES = 0` in P0 |
| P0.4 Detailed ingress outcomes | TODO | `aead/p0-transport` | transport owner | `port/src/chan/transport.rs`, `chan/ingress.rs`, `mesh_route.rs`, `aead_loop.rs` | - | - | stage/generation/lane/seq/duplicate/payload-MAC |
| P0.5 Extension preservation | TODO | `aead/p0-transport` | transport owner | `port/src/{aead_loop,devmnt,exportfs}.rs`, r9-9p `serve.rs` | - | - | `WireExtensions` / `AuthenticatedFrame` boundary |
| P0.6 Callback allocation + ordered Control queue | TODO | `aead/p0-callbacks` | callback owner | `port/src/{callback.rs,lease.rs,exportfs.rs,devmnt.rs,mesh.rs}` | - | - | `CallbackKind`, `PendingCallbacks`, ordered seal/write |
| P0.7 Async idle callback pump | TODO | `aead/p0-callbacks` | callback owner | `port/src/{devmnt.rs,aead_loop.rs,kproc.rs}`, arch tick hooks | - | - | no deadlock; ordered concurrent producers |
| P0.8 Monotonic timer + explicit datagram config | TODO | `aead/p0-transport` | transport owner | `port/src/{clock.rs,chan/transport.rs,devmnt.rs,exportfs.rs}`, arch timer hooks | - | - | idle server driving; explicit datagram mode |
| P0.9 r9term advisory skip + userland regressions | TODO | `aead/p0-userland` | userland owner | `tools/r9term/crates/r9term-proto/src/mux.rs`, r9-9p `tlv.rs`, `port/tests/aead_tlv.rs` | - | - | keep r9-9p skip behavior; stop using bit 9 |
| P0.10 Threat model, RFC status matrix, docs | TODO | `aead/p0-docs` | docs owner | `docs/threat-model.md`, `.planning/rfc-9p2000-aead.md`, `HowItWorks.md` | - | - | P0 RFC landing only |
| P0.11 Roadmap/requirements/state registration | TODO | `aead/p0-docs` | docs owner | `.planning/{ROADMAP,REQUIREMENTS,STATE}.md` | - | - | no reuse of completed phase numbers |
| P0 RED gate pins | TODO | `aead/p0-red` | RED-test owner | new `port/tests/aead_p0_resilience.rs` + userland tests | - | - | all P0 gate names |
| P0 xtask registration | TODO | `aead/p0-integration` | integration owner | `xtask/src/test9p.rs` | - | - | register new test target + count tests |

### P0 gate status

- [ ] `aead_lease_callback_wire_exact_lengths`
- [ ] `aead_negotiate_feature_mask_intersection_and_legacy_fallback`
- [ ] `aead_negotiate_required_feature_downgrade_is_refused`
- [ ] `aead_transport_ingress_reports_stage_generation_lane_and_seq`
- [ ] `aead_control_callback_pump_services_idle_client_in_order`
- [ ] `aead_userland_unknown_advisory_records_skip_cleanly`

### P0 verification

| Check | Run 1 | Run 2 | Notes |
|---|---|---|---|
| `cargo xtask check` | - | - | - |
| `cargo xtask clippy` | - | - | - |
| `cargo xtask test` | - | - | - |
| `cargo xtask test-9p` | - | - | default + scalar |
| `cargo xtask test-user` | - | - | userland/r9term |
| `git diff --check` | - | - | - |
| q35 boot-to-rio golden | - | - | venue/owner evidence |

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
