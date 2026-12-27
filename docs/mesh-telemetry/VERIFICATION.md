# Mesh Telemetry, RBAC, R9MS, and Meshviz — Verification Ledger

**Current status:** M0 contracts frozen; merged host work includes M1/M2 primitives, M3.1 authenticated route telemetry, M3.2/M3.4 identity/quota administration, M4.1 deferred export enforcement, M4.2 live R9MS/feedback mesh namespace service, M4.3 sealed compound probe/live collector transport and authenticated inference principal-capability bridge, bounded quota meter core, fixture meshviz/collector, and scoped inference guardrails on `main`. Production meshviz, route scoring, live inference VFS wiring, symmetric QEMU, and physical gates remain pending.
**Code status:** host-tested rate ring, shared feedback/coherent cache/GCRA, R9RBAC02 quota policy/lattice/u64 fencing, strict R9CS/R9MS/R9CF codecs, fixed-capacity quota meter core, domctl quota compiler/CST/explain, exportfs verified identity/quota metadata plus bounded quota admission/deferred pacing/flush/credit/rebase, live `#m` `/net/mesh` R9MS/feedback service with RBAC filtering, stable snapshots, volatile OBIN/text reads and shaping state, devmnt compound OBIN/soft-mount/deadline probe, r9-9p extended compound client/server volatility, authenticated route/session telemetry, relay deadline deduction, sealed `9P2000.aead` probe framing (`SOFT_MOUNT`/`EXT_DEADLINE`/`EXT_OBINARY`), volatile compound probe client, active-close live collector transport with cancellation accounting, inference principal-capability bridge, meshviz fixture shell/coverage oracle/collector, and authenticated inference guardrails exist; see §9 for exact commits and scope boundaries.
**Physical status:** no program-specific QEMU, fleet, network-hardware, or display-hardware evidence exists

This is an execution ledger, not a completion claim. Record exact commits, commands, results, measurements, and limitations after every integrated phase.

## 1. Evidence classes

| Class | Venue | Proves | Does not prove |
|---|---|---|---|
| **H — host** | Unit/integration tests, mathematical models, in-memory surfaces, mock devices | Algorithms, codecs, bounded lifecycle, interleavings, scene structure and host oracle pixels | Remote session behavior, QEMU integration, physical concurrency/scanout |
| **D — device/packet** | Exact 9P/AEAD packets, namespace/device oracles, readback and command captures | Wire bytes, flags, open format, volatility, credit, namespace and backend command semantics | Physical hardware correctness unless explicitly included |
| **Q — QEMU** | Named x86_64/aarch64 one/two-node r9 applications | Booted cross-architecture integration and real guest protocol/UI flows | Physical network behavior, SMP timing, VOP2/Mali/Venus/V3D hardware |
| **F — fleet** | Explicitly approved minimega/multi-node venue | Multi-node congestion, policy propagation and collector behavior at that venue | Universal performance or physical display claims |
| **P — physical** | Named board/network/backend with logs and captures | Actual SMP/network/display/release/vsync/performance behavior | Any backend or second board not exercised |

Never promote H, D, Q, or F evidence to P. Mali remains fail-closed without a real production display backend. Raspberry Pi/V3D is scope-pending under `.planning/PROJECT.md`.

## 2. Acceptance matrix

| Gate | Required scenarios | Minimum evidence | Status |
|---|---|---|---|
| **G0 baseline/contracts** | Current OBIN, RBAC, mesh/QID, transport, full-scene and active-worktree maps; owner-approved policy/coherent-record direction; RED vertical slices | H + recorded baseline | Contracts/baseline landed (`fdf21c01`); formal owner sign-off in final stop report |
| **G1 rate ring** | Exact 960 ms math; warm-up; independent RX/TX active fallback; idle/backward time; paused-writer ABA; rotation stress; exact inflight retirement; recent authenticated drops; minimum-RTT epoch; fixed size/alignment/memory | H + targeted Miri-scale interleavings | H pass (9 tests; `61e41eab`, `d3813853`); Miri-scale interleavings pending |
| **G2 wire ABI** | 64/96 golden vectors; typed flag conversion; Q8 nearest values; system `0xFF`/real anonymous identity; checked policy seq; every truncation; bad magic/pad/flags/enum; exact table length; text parity and resumable reads | H + D golden vectors | H+D pass (port `mesh_stats` 8 tests; meshviz wire 12 tests; `df019aa3`, `2a0ad085`) |
| **G3 compound transport** | Compound OBIN remains binary; ASCII control; trailing-clunk volatility; soft-mount/deadline bytes; relay deduction/expiry; real clocks; actual wire-byte accounting; existing OBIN regressions | H + D | Partial: kernel ExportSession compound OBIN/volatility and r9-9p server inheritance landed (`625958ad`, `e229932c`); devmnt compound probe read with outer OBIN, `SOFT_MOUNT`, relative `EXT_DEADLINE`, trailing-clunk volatility, and plain frame byte counts landed (`0b6ec605`, `c6b8987c`); r9-9p extended client compound OBIN/volatility/ASCII and server volatile reply propagation landed (`0da2ec3d`); relay deadline deduction/expiry helper and userland parity landed (`ad35182b`); production monotonic clocks landed (`3f7b6cb4`); sealed probe client/live collector and authenticated inference bridge landed host (`5af95dce`, `be76fd4e`); live multi-hop relay wiring pending |
| **G4 RBAC/config/admin** | R9RBAC01 compatibility; versioned quota vectors; malformed sections; five-tier lattice; provider/anon ceilings; deterministic interning/signing; canonical nixcfg parity; lossless domctl CST/explain; full-u64 live fencing across `u32::MAX` and `2^32` without stale-generation acceptance | H + real `nix eval` parity | Partial/landed host: R9RBAC02 codec/lattice/u64 fencing + canonical `mesh.rbac` schema and 120-positive/338-negative real Nix parity green (`f28a6404`, `a3979ca1`); domctl quota compiler/CST/explain landed (`d8607de4`); port FidMeta/FidAction full-u64 migration landed (`2567c5b7`); owner sign-off on format still pending |
| **G5 feedback/GCRA** | Independent model; oversize/zero/unlimited; cold authenticated drop; Q/J/BDP boundaries including jitter gap; wide ratios; coherent two-tick publication; stale-writer rejection; cancellation/debt rebase; Q8 quantization without exact-inverse claims | H | H core pass (`465abd80`, `d3813853`; GCRA 8 tests); separate independent u128 model file pending |
| **G6 identity/enforcement** | Verified provider identity; eight-byte wire handle unchanged; full-u64 FidMeta/FidAction/lease/cache generations; stable debt; anonymous parent ceiling; byte/IOPS/FID rollback; short reads; early admission; deferred exact-once pace/flush/teardown; control progress; replacement credit agreement; zero-credit wakeup | H + D | Partial/landed host: bounded quota core (7 tests; `20ead83e`); exportfs verified identity, quota metadata, bounded admission, deferred exact-once pacing/flush/deadline, short-read/rollback reconciliation, replacement stream credit with zero-credit wakeup, and live debt rebase landed (`5f848a99`, `148851f8`); full-u64 FidMeta/FidAction (`2567c5b7`); route telemetry (`fc666b64`); live mesh/QEMU persona gates pending |
| **G7 R9MS namespace** | Nonconflicting QIDs; owner/auditor/deny/provider/anon/system rows; no unauthorized directory leak; one policy generation per snapshot; volatile unpadded fresh reads; stable aligned pagination; current shaping; slot exhaustion | H + D; Q at M6 | Partial/landed host: `#m` `/net/mesh/{stats,feedback,<conv>/stats,<conv>/feedback}` service landed with QIDs 5/6, RBAC owner/auditor/deny/provider/anon/system filtering, 64-row/64-snapshot bounds, stable authorized snapshot generations, exact 96/192-byte binary reads, short-buffer/unaligned errors, fresh volatile reads, text parity, current-window shaping (including meter throttle with Q8=255), synthetic volatile `/net/mesh` RootVfs exposure (4 namespace tests + mesh lib test), and sealed probe/live collector integration host tests (`5af95dce`, `be76fd4e`); QEMU gate pending |
| **G8 collector** | First-probe and resume budgets; actual-byte debt; single flight; strict >80-record pagination; multi-link/drop history; per-target denial; dynamic add/remove; queued invalidation plus active in-flight close with retransmission/timer suppression; zero telemetry emissions after cancellation acknowledgement within 250 ms; no resume burst; bounded channels/history/state | H + D/Q | Partial/landed host: fixture collector/wire tests (21 tests; `2a0ad085`) plus live sealed transport probe/cancellation/budget reconciliation tests (10 probe tests; `5af95dce`, `be76fd4e`); QEMU/quiescence venue evidence pending |
| **G9 meshviz/inspector** | Coverage sprite clips/order/pixels/atlas lifetime; shaping/degraded transitions; four base/elastic values; Member metadata immunity; regime/policy/Q8/provenance; empty graph chrome; stale-node removal; deterministic scene oracle; idle skip; one draw/present | H + D/mock backends; Q at M6 | Partial: fixture shell/oracle/view/layout/coverage/atlas accessor tests pass (50 tests incl. r9-gpui window_atlas; `918cd862`, `365de519`, `2a0ad085`); production interactive shell/live window wiring pending |
| **G10 routing** | Cold priors; inflight/jitter; recent-drop recovery; degraded/shaping translation; anti-flap; real rebind; explicit union priority/checkpoint isolation preserved | H + D/Q | Not started |
| **G11 scoped inference** | Authenticated principal-capability bridge from sealed transport; unauthenticated `uname` cannot select identity; anonymous cannot load/reset/enumerate foreign sessions; bounded sessions/prompt/output/tokens/admission; remote `/mnt/llm` and exported GPU scopes; local GPUI/display unchanged; synthetic fixtures only | H + D/Q where applicable | Partial: authenticated guardrail module/tests pass (5 tests; `a6afc2da`); M4.3 sealed transport principal-capability bridge and fixture conformance landed (`5af95dce`, `be76fd4e`); vfs guardrail wiring pending |
| **G12 symmetric integration** | Two-node telemetry and filtering; three-persona shaping at `Q >= 2.2` or authenticated drop; live re-quota without reconnect/reissue; security-flood isolation; collector budget/quiescence; meshviz full scene | Q on x86_64 and aarch64 | Not started (QEMU gates pending) |
| **G13 sustained load** | Ring/cache/meter/slot/atlas/collector pressure; malformed floods; reset/fallback/recovery; bounded memory/queues; network overhead; p50/p95/p99 timings; repeat checks | H + Q; F when authorized | Partial host boundedness/concurrency tests only; network/perf percentiles and QEMU pressure pending |
| **G14 physical** | Authorized network/SMP; Orange Pi CPU/VOP2; real/fail-closed Mali; scope-gated V3D; optional second-board/fleet/Venus evidence | P for named authorized venues | Pending venue/scope |
| **G15 hygiene** | All named tests registered; affected checks twice; native builds; docs/evidence accurate; zero unsafe additions; worktrees/logs bounded and pruned | H/P as applicable | Partial: port mesh/telemetry, compound, and RBAC suites plus meshviz/r9-infer suites registered in `test-9p`/`test-user` (`59bd32c8`); affected host set rerun; native builds/full-gate app registration and worktree pruning pending |

## 3. Mandatory negative and adversarial tests

At minimum prove:

- Delayed old writers cannot charge a recycled rate bucket; stale cache refreshes cannot overwrite newer ticks.
- MAC/replay floods and forged route headers cannot select congestion floors or admit a peer.
- Anonymous fairness buckets cannot multiply the parent allowance; quota-ID/path/policy changes cannot reset debt.
- Oversized cost cannot pass an idle under-burst meter; zero rate/burst cannot synthesize a 4 KiB window.
- A paced/cancelled/flushed/torn-down request cannot reserve uncommitted debt or reply twice.
- `Tclunk`, `Tflush`, rekey, and lease control still progress while data meters are saturated.
- R9CS degraded bits never become R9MS shaping bits; real anonymous/shared-system identities never collide.
- R9MS v1 policy sequence never truncates silently; handles, fids, leases, and caches distinguish generations across `u32::MAX`/`2^32`; short buffers are not fake EOF; malformed tables are not empty tables.
- Q8 is not inverted to invent exact Member/Roads/Anon FP10 values; cold anchors do not return unity; unknown drops are not zero.
- An unrelated node's policy update cannot re-enable a denied target; hidden time cannot refill a telemetry burst.
- Multiple conversations between one node pair do not share drop history; removed reporters cannot retain nodes or selection.
- Quiescence invalidates queued work and actively closes in-flight transport with retransmission/timer suppression. Local generation invalidation alone is insufficient. The zero-emission window starts at cancellation acknowledgement (within 250 ms); pre-ack packets and teardown close bytes are logged separately.
- Coverage atlas eviction cannot release current-frame tiles; empty graphs retain chrome but no graph primitives.
- Public-inference rejection cannot change meshviz/GPUI presentation, and host tests download no model.
- Missing test files, empty filters, unregistered flake apps, or zero-test legs fail by name.

## 4. Standard affected commands

Run affected commands during work. Run the complete affected set twice after final integration.

```sh
cargo test -p ds -p port
cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml

cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo run --manifest-path tools/nixcfg-parity/Cargo.toml

cargo test --manifest-path sys/src/libstd_r9/examples/meshviz/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/discover/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/r9-infer/Cargo.toml

cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test-9p
cargo xtask test-user

cargo xtask std --arch x86_64 --program meshviz
cargo xtask std --arch aarch64 --program meshviz
cargo xtask std --arch x86_64 --program domctl
cargo xtask std --arch aarch64 --program domctl
cargo xtask std --arch x86_64 --program discover
cargo xtask std --arch aarch64 --program discover
cargo xtask std --arch x86_64 --program r9-infer
cargo xtask std --arch aarch64 --program r9-infer
cargo xtask build --arch aarch64 --config orangepi5pro

cargo xtask gate --full --arch x86_64
cargo xtask gate --full --arch aarch64

git diff --check
```

The parity executable runs from the repository root and takes no `--fixtures` argument. New fixtures must be registered in both catalogs. New port tests must be listed in `xtask/src/test9p.rs`; new user programs/tests and integration suites must be registered deliberately because `test-user` alone is not a manifest-wide integration-test runner. New full-gate apps must exist in `flake.nix` and the applicable full/mesh lists.

Record additional named mesh-gate commands after M5.5 rather than inventing flags:

```text
Named telemetry/RBAC/meshviz gate commands: pending M5.5 registration
Optional minimega/fleet command: pending owner-approved venue
Physical commands and board identities: pending M7.1
```

## 5. Oracle requirements

### 5.1 Mathematical and concurrency oracles

- Compare GCRA with an independent `u128` mathematical model over initial burst, debt, oversize, cancellation, rebase, zero/unlimited, and time-wrap cases.
- Compare server and inspector feedback with the same pure function and synchronized inputs exactly. Do not use a ±1 tolerance to conceal independent implementations.
- Test paused writer/refresh interleavings deterministically, then add concurrent stress. A stress test alone is not proof of the ABA or cache protocol.
- Use fixed fixture time and actual packet lengths for rate/credit/budget oracles.

### 5.2 Full-scene oracle

1. Drive retained graph/inspector state through additions, disjoint updates, selection, shaping/degraded transitions, hide/removal, empty graph, resize, fallback, and recovery.
2. Build the complete current scene with coverage masks/text and explicit background.
3. Compare against a deterministic from-scratch scene and available backend oracle pixels.
4. Assert back-to-front order, effective clips, shared atlas identity/uploads/lifetime, one `R9Window::draw_frame`, and no idle operation.
5. Do not compare with a freshly constructed force solver whose velocities/positions differ. Compare deterministic scene output for identical retained state.

### 5.3 Performance/network budget protocol

Record named hardware, architecture, acceleration, screen, graph size, peer count, and load. Measure:

- Ring writer/reader and cache publication latency.
- Export charge/deferred completion latency and actual throughput by persona.
- Collector request/response bytes, probes/s, active-link percentage, idle bytes/s, denied retries, and post-quiescence packets.
- Layout/coverage generation and complete frame p50/p95/p99.
- Principal/slot/graph/history/atlas/channel memory and peak queue depth.
- Live re-quota convergence and route failover/recovery time.

The original `<2.5 ms` P99, 300 ms convergence, and exact FPS claims are not universal TCG guarantees. They require a named controlled venue and measured result. Budget assertions use defined windows and include the first probe and resume bursts.

## 6. Physical evidence record

| Date | Venue | Backend/network | Commit | Scenario | Result | Evidence |
|---|---|---|---|---|---|---|
| Pending | Approved physical network venue | Authenticated mesh/SMP | TBD | G14 telemetry/enforcement | Not run | TBD |
| Pending | Orange Pi 5 Pro / RK3588S | CPU `/dev/draw` + VOP2 | TBD | G14 meshviz | Not run | TBD |
| Pending | Orange Pi 5 Pro / RK3588S | Real Mali display or fail-closed audit | TBD | G14 meshviz | Not run | TBD |
| Scope-pending | Raspberry Pi/BCM2711 only after owner approval | V3D | TBD | G14 meshviz | Out of scope; not run | TBD |
| Venue-pending | Second approved board | Distributed mesh | TBD | G14 multi-board | Not run | TBD |
| Venue-pending | Approved Venus venue | Venus destination pixels | TBD | G14 meshviz | Not run | TBD |

RK3588S has no VideoCore/V3D path. Raspberry Pi is out of scope without explicit owner approval. A second board is not assumed. Physical completion is never inferred from mocks or QEMU.

## 7. Phase ledger

| Phase | Integration commits | Evidence and results | Status |
|---|---|---|---|
| M0 contracts | `fdf21c01`, `6a737424`, `47360bde` | Frozen baseline/policy/telemetry/concurrency/meshviz decisions, amended RBAC spec, golden fixtures, RED vertical slices | Contract package landed; formal owner sign-off in final report |
| M1 scaffolding/primitives/fixtures | `713f7721`, `c445d081`, `e1add6aa`, `b40c601b` | Compile-only module roots/stubs, standalone meshviz crate, test registrations | Landed |
| M1.1 rate ring | `61e41eab` | `cargo test -p ds --test rate_ring`: 9 passed | Landed |
| M1.2 RBAC quota/lattice/fencing | `f28a6404` | r9-rbac lib 13 + membership 7 + quota 6 passed; R9RBAC01 unchanged; u64 fencing across `u32::MAX`/`2^32` | Landed |
| M1.3 strict wire codecs | `df019aa3` | `cargo test -p port --test mesh_stats`: 8 passed; golden R9CS/R9MS/R9CF malformed/identity/Q8/pagination vectors | Landed |
| M1.4 meshviz fixture shell/oracle | `918cd862` | meshviz layout/view/coverage_oracle 25 passed | Landed |
| M2.1 shared feedback/GCRA/cache | `465abd80`, `d3813853` | `cargo test -p ds --test gcra`: 8 passed; Q8 vectors, jitter gap, cold drops, wide/oversize/zero, cancel/rebase, coherent publication | Landed |
| M2.3 nixcfg quota schema/parity | `a3979ca1` | `cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml`: 171+32+13+6+16+1 passed; `cargo run --manifest-path tools/nixcfg-parity/Cargo.toml`: 120 positive, 338 negative, 10 fleet nodes, 16 traps, flake check green | Rust/Nix schema + positive fixture landed |
| M2.4 GPUI atlas accessor | `365de519` | `cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml --test window_atlas`: 2 passed | Landed |
| M2.2/M2.5/M2.6 compound OBIN/volatility/deadline/clock | `625958ad`, `e229932c`, `0b6ec605`, `3f7b6cb4`, `c6b8987c`, `0da2ec3d`, `ad35182b` | `local_ext_test` 3 passed; `aead_semantics` 15 passed; `aead_transport` 67 passed; `devmnt_test` 34 passed; r9-9p 106 passed (extended compound client OBIN/ASCII/volatility); `aead_tlv` 31 passed (port/userland deadline parity); `forward::tests` relay deadline passed; production clocks in aead_loop/exportfs | Partial: sealed probe client/live collector and live relay deadline wiring pending |
| M2.3/M3.4 domctl quota compiler/CST/explain | `d8607de4` | domctl full manifest 28 lib + 1 qr + 7 rbac gates + 2 membership passed; r9-rbac lib 13 + membership 7 + quota 6 passed; manual compile/sign/explain/mutations on `valid-mesh-rbac-quotas.nix` | Landed host |
| M3.1 authenticated route instrumentation | `fc666b64` | `cargo test -p port --test mesh_route_telemetry`: 5 passed; `aead_p1_reliability` 12, `aead_p2_multipath` 9, `aead_transport` 67 passed; authenticated RX/TX/RTT, exact inflight retirement, deadline drops separate from security rejects, bounded snapshots, union soft-bypass health propagation | Landed host |
| M3.2 export identity/full-u64/quota metadata | `2567c5b7`, `5f848a99` | `exportfs_rbac_reclaim` 15 passed (full-u64 across 2^32, verified identity, v2 quota cache/live swap, anonymous default vs v1 unlimited); `audit_t2a_exportfs` 4 passed; `aead_exportfs` 6 passed | Landed host metadata; export enforcement pending |
| M3.3 bounded quota meter core | `20ead83e`, `85d6abc6` | `cargo test -p port --test quota_enforcer`: 7 passed; anonymous parent, stable debt, rollback, short-read refund, throttle window, table reclaim | Landed (pure core) |
| M4.1 deferred export enforcement | `148851f8` | `cargo test -p port --test exportfs_rbac_reclaim`: 23 passed (quota early admission, stateful fid reject/release, short-read refund, failed-write rollback, deferred pacing exact-once, Tflush cancellation, 64-entry bound, Tstream replacement credit and zero-credit wakeup, live rate rebase); `aead_semantics` 15, `aead_exportfs` 6, `quota_enforcer` 7 passed; mesh server now uses production monotonic clocks | Landed host |
| M4.2 live R9MS/feedback namespace | `e68b1c49` | `cargo test -p port --test mesh_stats_namespace`: 4 passed (nonconflicting QIDs/96-192 byte/text/freshness/shaping, owner/auditor/deny/provider/anon/system rows + directory filtering, snapshot staleness/row-generation/slot exhaustion, full-u64 policy overflow vs R9CF); `cargo test -p port --lib mesh::tests`: 9 passed (includes synthetic volatile `/net/mesh` RootVfs OBIN/text/feedback); `cargo test -p port --test mesh_stats`: 8, `mnt_ring_test`: 9, `quota_enforcer`: 7, `exportfs_rbac_reclaim`: 23, `aead_semantics`: 15, `aead_exportfs`: 6, `audit_t2a_exportfs`: 4, `mesh_route_telemetry`: 5 passed; `cargo test -p xtask --lib test9p`: 10 passed (68 specs, 34 default/scalar pairs) | Landed host; live probe/collector host integration landed in M4.3 |
| M4.3 sealed compound probe/live collector/inference bridge | `5af95dce`, `be76fd4e` | `cargo test --manifest-path .../meshviz/Cargo.toml`: 58 passed; probe integration 10 passed (sealed Walk->Open(OBIN)->Read->Clunk with SOFT_MOUNT/relative EXT_DEADLINE/volatile 0x80 mode-0 reply/no page or bulk conversion/exact framing bytes, ASCII control, denied/short/EIO-compound fail-closed, real socket live collector pagination + exact wire reconciliation, blocked sealed cancellation ack <=250 ms with zero post-ack bytes and teardown close accounting, 64-op bound, inference bridge fixture + full-u64 keyed-BLAKE3 checks); r9term-proto 39+9, meshsession 37, r9-9p 106, xtask testuser 11 passed (rounds 1 and 2) | Landed host; QEMU/live relay wiring pending |
| M3.5 fixture collector/wire | `2a0ad085` | meshviz wire 12 + collector 9 + coverage_atlas 2 + existing fixture 32 = 48 passed | Fixture landed; live transport pending |
| M5.3 scoped inference guardrails | `a6afc2da`, `3de4cf79` | `cargo test --manifest-path .../r9-infer/Cargo.toml --test guardrail.rs` 5 passed; full r9-infer suite passed; integration suite registered in test-user | Host guardrail landed; M4.3 sealed transport principal-capability bridge landed; vfs guardrail wiring pending |
| M5.5 gate registration hygiene | `59bd32c8` | `cargo test -p xtask --lib test9p`: 10 passed; 33 default/scalar legs (66 specs) including `mesh_route_telemetry`, `local_ext_test`, `exportfs_rbac_reclaim`, `mesh_stats`, `quota_enforcer` | Partial: host test legs registered; native/full-gate apps pending M5.1/M5.4 |
| M2/M3/M4/M5/M6/M7 remainder | — | — | Pending: live R9MS mesh service, export enforcement/pacing/credit, sealed probe/live collector, production meshviz, route scoring, inference transport/vfs bridge, native/full-gate registration, symmetric QEMU, stress/perf, physical/scope gates |

## 8. Current planning validation

- Three read-only codebase mappings were used to align the package with actual current paths and APIs.
- Baseline planning used no implementation/QEMU/fleet/physical runs; post-M0 host evidence is recorded in §9.
- Existing full-scene host evidence is a reusable baseline only; it is not meshviz evidence.
- Existing unrelated dirty files and worktrees are outside this program and must not be cleaned or committed incidentally.

## 9. Landed host evidence (2026-12-26)

All results below are host evidence (H) unless noted; packet/golden vectors are D-capable fixture checks. No QEMU, fleet, or physical run was performed.

Commands and results (integration branch, host):

```text
cargo test -p ds --lib                        147 passed, 3 ignored
cargo test -p ds --test rate_ring             9 passed
cargo test -p ds --test gcra                  8 passed
cargo test -p port --test mesh_stats          8 passed (D golden fixtures)
cargo test -p port --test mesh_stats_namespace 4 passed (M4.2 R9MS namespace)
cargo test -p port --test quota_enforcer       7 passed
cargo test -p port --test aead_semantics      15 passed
cargo test -p port --test aead_exportfs        6 passed
cargo test -p port --test local_ext_test       3 passed (compound OBIN/soft-mount/deadline)
cargo test -p port --test aead_transport      67 passed
cargo test -p port --test devmnt_test         34 passed
cargo test -p port --test audit_t2a_exportfs   4 passed
cargo test -p port --test exportfs_rbac_reclaim 23 passed (v2/identity + M4.1 quota enforcement/deferred pacing/credit/rebase)
cargo test -p port --test mesh_route_telemetry 5 passed
cargo test -p port --test aead_tlv             31 passed
cargo test -p port --lib forward::tests        1 passed
cargo test -p port --lib mesh::tests           9 passed (includes volatile RootVfs /net/mesh)
cargo test -p xtask --lib test9p               10 passed (68 specs, 34 default/scalar pairs)
cargo test -p port --lib exportfs              5 passed (full port --lib: 665 passed, 1 unrelated devcons hostowner failure)
cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml
  lib 13, membership 7, quota 6 passed
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
  171 + 32 + 13 + 6 + 16 + 1 passed
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
  parity 7 passed; cargo run reports 120 positive, 338 negative, 10 fleet nodes, 16 fleet traps, flake check green
cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml --test window_atlas
  2 passed
cargo test --manifest-path sys/src/libstd_r9/examples/meshviz/Cargo.toml
  58 passed (wire 12, collector 9, probe 10, coverage_atlas 2, coverage_oracle 7, layout 7, view 11)
cargo test --manifest-path tools/r9term/crates/r9term-proto/Cargo.toml
  lib 39 + mux 9 passed (EXT_DEADLINE and SOFT_MOUNT seal validation)
cargo test --manifest-path sys/src/libstd_r9/examples/meshsession/Cargo.toml
  lib 37 passed
cargo test --manifest-path sys/src/libstd_r9/examples/r9-9p/Cargo.toml
  106 passed (lib incl. extended compound client/volatility tests)
cargo test --manifest-path sys/src/libstd_r9/examples/r9-infer/Cargo.toml
  full manifest passed (guardrail 5; existing vfs/model/pipeline/etc passed)
cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml
  lib 28 + 1 + rbac gates 7 + membership 2 passed (post-merge)
cargo test -p xtask --lib testuser
  11 passed
git diff --check
  clean
```

Scope and limitations:

- Zero new unsafe blocks/sites; all new modules are `#![forbid(unsafe_code)]` or existing safe modules. Raw struct transmutation, new syscalls, 9P envelope changes, and new dependencies beyond the existing path crates were not introduced. `r9-rbac` was added as a path dependency of `r9-nixcfg` and `r9-infer` for the shared quantity parser/capability types.
- `port/src/exportfs.rs` diff shown at owner stop: compound inner `Topen`/`Tcreate` inherit the outer `TCompound` `EXT_OBINARY` format; `Rcompound` preserves `EXT_QID_VOLATILITY` from a volatile `Tread` even when a trailing `Tclunk` removes the reply fid; `SimpleVfs` records opened formats for the regression oracle. Existing `O_BINARY`/`OpenFormat` remains the only open-format mechanism; no `OMODE_BINARY` was added.
- `fossil/src/rbac.rs`, `HandlePermit.validated_policy_seq`, and `port/src/exportfs.rs` `FidMeta`/`FidAction` now use full `u64` policy generations without low-32-bit truncation. `exportfs` accepts `DecodedPolicyV2` handles, preserves verified provider/claims/UID/tier identity per session/fid, caches server-side quota profile ids, and recomputes them after live policy changes. `R9RBAC02` quota metadata/enforcement wiring is host-tested only; actual byte/IOPS pacing remains M4.1.
- `port/src/chan/transport.rs` now owns a bounded `RateAccumulatorRing` per authenticated session: sealed TX/RX inner-frame bytes, ACK RTT samples, exact retained-frame inflight retirement, timeout/expired-deadline authenticated drops, and separate security-reject accounting; `MeshPeer::telemetry_snapshot` is the bounded route/session hook. Forward relay deadline deduction is a tested helper (`forward::relay_deadline`) with port/userland `deduct_deadline` parity; wiring it into a live multi-hop relay remains pending.
- `port/src/exportfs.rs` now evaluates R9RBAC02 quota profiles before VFS allocation/dispatch (`quota_enforcer` receipts), rejects stateful fid limits before `vfs.open`, rolls back failed writes, reconciles short reads, and bounds deferred paced requests to 64 entries. Deferred requests dispatch exactly once at due time, honor relative `EXT_DEADLINE`, return `deadline expired` on expiry, and are canceled by `Tflush`, clunk/remove, rekey, policy swap, or connection close. `Tstream` quota ceilings replace advertised `EXT_STREAM_PRIO` credit exactly, zero burst/rate installs zero credit, positive replacement increments the wakeup seam, and live rate changes rebase debt via `quota_enforcer`. Export owner sign-off for `port/src` was received before this slice.
- `port/src/mesh.rs` now exposes the live `#m` R9MS namespace with nonconflicting QIDs (`MESH_STATS=5`, `MESH_FEEDBACK=6`) and per-connection stats/feedback via `devno`; aggregate stats is a 96-byte `R9MS` sequence, per-connection stats is 64-byte `R9CS0001`, and feedback is binary-only 144-byte `R9CF0001`. Snapshots capture one full-u64 policy generation and row-set generation with a 64-slot row table and 64-token snapshot ring; offset 0 refreshes, offset > 0 is record/byte aligned and returns an explicit stale-snapshot error on policy or row-set changes. Authorization evaluates effective v1/v2 RBAC permissions (deny, guardrails, provider ceilings, anonymous ceiling) on `/net/mesh` scopes; `PermMask::DELEGATE` on the stats scope is the explicit configured audit/aggregate-visibility grant (never a hardcoded group bit), otherwise callers see only owner-matching rows. Directory walks/listings filter unauthorized connection entries, `stat` checks `STAT`, and owner kinds map anonymous→`0xFFFF_FFFF`/tier 0, system→`0`/tier `0xFF`, domain/federated→their verified UID/tier. Shaping flags combine current-window feedback scales and `PrincipalMeterTable` throttle state (including throttle-only shaping with Q8=255). The mesh export `RootVfs` synthesizes `/net/mesh` under a configured stats policy and reports stats/feedback qids as `VolatilityClass::Volatile`. Live mesh worker registration shares one bounded quota table per server process; installing the live stats policy remains an explicit seam (`set_stats_policy`) pending live session policy wiring in M4.3/M6.
- No p50/p95/p99 performance, network-byte budget, memory-footprint measurement, QEMU boot, native `xtask std` build, or full gate was run in this slice. Static capacities are documented in code/decisions and test assertions; measured resource/performance evidence remains required by G13/G15.
- Repeat verification: the full host affected command set was run twice after final integration with identical pass results (round 1 and round 2), including Rust/Nix parity (120 positive / 338 negative / 10 fleet nodes / 16 fleet traps, flake check green). Raw logs were kept under `target/gates/mesh-telemetry/repeat/round{1,2}.log` (ignored build output outside the committed tree).
- Worktree state: three execution worktrees were created within budget (integration, kernel, meshviz); kernel and meshviz commits are reachable from the integration branch and the completed worker worktrees were pruned after their merged branches remained intact. Branches are retained pending owner acceptance.
- M4.3 adds `r9term-proto::mux` `EXT_DEADLINE` parsing/encoding and caller-set `SOFT_MOUNT` flags, standalone `meshviz::probe` sealed `9P2000.aead` client/live transport (bounded 64 in-flight ops, worker per op, active close cancellation with pre-ack/framing byte accounting, teardown bytes logged separately, zero emissions after acknowledgement), and an authenticated inference principal-capability bridge using the frozen domain/keyed-BLAKE3 canonical layout. Host tests drive a real Unix socketpair sealed server and blocked-read cancellation; no live QEMU or multi-hop relay wiring was exercised.
- Pending work remains: live relay deadline wiring, live stats policy/session wiring, M5.1 production interactive meshviz, M5.2 route scoring, M5.3 inference VFS bridge wiring, M5.4/M5.5 native/full-gate registration, M6 symmetric/stress/perf/repeat verification, and M7 authorized physical evidence. Physical/scope gates remain pending; Mali remains fail-closed and Raspberry Pi/V3D remains scope-pending.
