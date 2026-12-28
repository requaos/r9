# Mesh Telemetry, RBAC, R9MS, and Meshviz — Verification Ledger

**Current status:** M0–M5 host program landed; M6.1 aarch64 two-node QEMU telemetry/RBAC gate passed twice (owner/auditor/denied personas plus live signed-policy sequence 1→2 reload on one held sealed session); M6.2 host stress/performance measurements landed; M6 follow-up adds a two-hop relay-chain deadline test, production `r9-infer --serve` capability/scope/fail-closed CLI coverage, live aarch64 QEMU discovery/roaming/rebind gate passing twice (fresh Noise reclaim-token refresh plus single control write), 1000-probe meshviz `--probe-soak` runs on the telemetry gate, and host network-overhead byte-percentile budgeting. Symmetric x86_64 QEMU execution needs an x86_64-linux venue; full QEMU shaping/security-flood/quiescence evidence, optional fleet/minimega, and M7 physical/scope gates remain pending; the desktop-a64 gate built/booted its meshviz image but stopped at a pre-existing D-29 font-fixture expectation before the A2 meshviz checks (§10–§11).
**Code status:** host-tested rate ring, shared feedback/coherent cache/GCRA, R9RBAC02 quota policy/lattice/u64 fencing, strict R9CS/R9MS/R9CF codecs, heap-backed fixed-capacity quota meter core, domctl quota compiler/CST/explain, exportfs verified identity/quota metadata plus bounded quota admission/deferred pacing/flush/credit/rebase, live `#m` `/net/mesh` R9MS/feedback service with RBAC filtering, stable snapshots, volatile OBIN/text reads and shaping state, devmnt compound OBIN/soft-mount/deadline probe, r9-9p extended compound client/server volatility, authenticated route/session telemetry, live relay deadline deduction/expiry and two-hop chain deadline tests, fresh-Noise-capability reclaim-token refresh on transport rebind, sealed `9P2000.aead` probe framing (`SOFT_MOUNT`/`EXT_DEADLINE`/`EXT_OBINARY`), volatile compound probe client, active-close live collector transport with cancellation accounting, meshviz sustained probe soak and host wire-byte percentile budgets, authenticated inference principal-capability bridge and capability-bound scoped inference VFS with production `--serve` CLI coverage, interactive meshviz `R9Window`/frame-pipeline/quiescence/lifecycle shell with live probe factory, route scoring with explicit priority/isolation, live route rebind and single ctl writes, meshviz catalog/desktop packaging, image/desktop registration, and named host/QEMU gate registration exist; see §9–§11 for exact commits and scope boundaries.
**Physical status:** no program-specific fleet, network-hardware, or display-hardware evidence exists. QEMU a64 evidence is recorded in §10; x86_64 QEMU execution requires an x86_64-linux host/CI venue and is not claimed from aarch64-darwin.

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
| **G3 compound transport** | Compound OBIN remains binary; ASCII control; trailing-clunk volatility; soft-mount/deadline bytes; relay deduction/expiry; real clocks; actual wire-byte accounting; existing OBIN regressions | H + D | Partial: kernel ExportSession compound OBIN/volatility and r9-9p server inheritance landed (`625958ad`, `e229932c`); devmnt compound probe read with outer OBIN, `SOFT_MOUNT`, relative `EXT_DEADLINE`, trailing-clunk volatility, and plain frame byte counts landed (`0b6ec605`, `c6b8987c`); r9-9p extended client compound OBIN/volatility/ASCII and server volatile reply propagation landed (`0da2ec3d`); relay deadline deduction/expiry helper and userland parity landed (`ad35182b`); production monotonic clocks landed (`3f7b6cb4`); sealed probe client/live collector and authenticated inference bridge landed host (`5af95dce`, `be76fd4e`); live relay deadline deduction/expiry wired through `ExportVfs::set_request_deadline`/`UpstreamExportClient` and tested (`cef2ad89`); a64 QEMU sealed probe `--probe-once` verified 1 R9MS/96-byte row over a held real session (`ba555e44`, `1616a6f3`); two-hop relay-chain test proves per-hop residence deduction (1000 ms → 500 ms at origin) and second-hop expiry dropping before the origin VFS (`d9703dde`; §11); x64 venue pending |
| **G4 RBAC/config/admin** | R9RBAC01 compatibility; versioned quota vectors; malformed sections; five-tier lattice; provider/anon ceilings; deterministic interning/signing; canonical nixcfg parity; lossless domctl CST/explain; full-u64 live fencing across `u32::MAX` and `2^32` without stale-generation acceptance | H + real `nix eval` parity | Partial/landed host: R9RBAC02 codec/lattice/u64 fencing + canonical `mesh.rbac` schema and 120-positive/338-negative real Nix parity green (`f28a6404`, `a3979ca1`); domctl quota compiler/CST/explain landed (`d8607de4`); port FidMeta/FidAction full-u64 migration landed (`2567c5b7`); canonical single-role quota join fix and regression (`83bc9a1d`); live signed v2 policy load/swap over `#m/ctl` (`6b1a961b`) exercised in a64 QEMU gate seq 1→2 (`1616a6f3`); owner sign-off on format still pending |
| **G5 feedback/GCRA** | Independent model; oversize/zero/unlimited; cold authenticated drop; Q/J/BDP boundaries including jitter gap; wide ratios; coherent two-tick publication; stale-writer rejection; cancellation/debt rebase; Q8 quantization without exact-inverse claims | H | H core pass (`465abd80`, `d3813853`; GCRA 8 tests); separate independent u128 model file pending |
| **G6 identity/enforcement** | Verified provider identity; eight-byte wire handle unchanged; full-u64 FidMeta/FidAction/lease/cache generations; stable debt; anonymous parent ceiling; byte/IOPS/FID rollback; short reads; early admission; deferred exact-once pace/flush/teardown; control progress; replacement credit agreement; zero-credit wakeup | H + D | Partial/landed host: bounded quota core (7 tests; `20ead83e`); exportfs verified identity, quota metadata, bounded admission, deferred exact-once pacing/flush/deadline, short-read/rollback reconciliation, replacement stream credit with zero-credit wakeup, and live debt rebase landed (`5f848a99`, `148851f8`); full-u64 FidMeta/FidAction (`2567c5b7`); route telemetry (`fc666b64`); live factotum extended-done capability identity, per-session signed stats policy sync and signed policy-seq loader (`6b1a961b`); heap-backed meter table and boxed session stack (`cc91a767`); a64 QEMU owner/auditor/deny identities and live policy-seq reload on one held session passed twice (§10); throttled three-persona shaping/authenticated-drop QEMU and x64 venue pending |
| **G7 R9MS namespace** | Nonconflicting QIDs; owner/auditor/deny/provider/anon/system rows; no unauthorized directory leak; one policy generation per snapshot; volatile unpadded fresh reads; stable aligned pagination; current shaping; slot exhaustion | H + D; Q at M6 | Partial/landed host: `#m` `/net/mesh/{stats,feedback,<conv>/stats,<conv>/feedback}` service landed with QIDs 5/6, RBAC owner/auditor/deny/provider/anon/system filtering, 64-row/64-snapshot bounds, stable authorized snapshot generations, exact 96/192-byte binary reads, short-buffer/unaligned errors, fresh volatile reads, text parity, current-window shaping (including meter throttle with Q8=255), synthetic volatile `/net/mesh` RootVfs exposure (4 namespace tests + mesh lib test), and sealed probe/live collector integration host tests (`5af95dce`, `be76fd4e`); a64 QEMU live probe passed twice with owner/auditor authorized rows, denied persona, and policy_seq 2 after live reload (`ba555e44`, `1616a6f3`); QEMU shaping/security-filter expansion and x64 venue pending |
| **G8 collector** | First-probe and resume budgets; actual-byte debt; single flight; strict >80-record pagination; multi-link/drop history; per-target denial; dynamic add/remove; queued invalidation plus active in-flight close with retransmission/timer suppression; zero telemetry emissions after cancellation acknowledgement within 250 ms; no resume burst; bounded channels/history/state | H + D/Q | Partial/landed host: fixture collector/wire tests (21 tests; `2a0ad085`), live sealed transport probe/cancellation/budget reconciliation tests (10 probe tests; `5af95dce`, `be76fd4e`), and interactive app quiescence cancellation/suppression/lifecycle tests (`0f564efb`); M6.2 bounded collector/peer/malformed flood stress and timing run (`414facea`, 4 tests; §10); QEMU/quiescence venue evidence pending |
| **G9 meshviz/inspector** | Coverage sprite clips/order/pixels/atlas lifetime; shaping/degraded transitions; four base/elastic values; Member metadata immunity; regime/policy/Q8/provenance; empty graph chrome; stale-node removal; deterministic scene oracle; idle skip; one draw/present | H + D/mock backends; Q at M6 | Partial/landed host: fixture shell/oracle/view/layout/coverage/atlas accessor tests plus interactive `R9Platform`/`R9Window::draw_frame`, text prepaint, hitboxes, quiescence and collector lifecycle tests pass (62 meshviz tests incl. app 4; r9-gpui window_atlas 2; `918cd862`, `365de519`, `2a0ad085`, `0f564efb`); M6.2 bounded layout/atlas pressure and complete-scene stress timing run (`414facea`, 4 tests); meshviz image/desktop registration and `--window-once`/`--probe-once` QEMU modes wired (`684712bb`, `ba555e44`, `1616a6f3`); desktop image built and booted on aarch64 HVF; A2 meshviz checks not reached because the pre-existing tail expects old D-29 tiny font fixtures (§10) |
| **G10 routing** | Cold priors; inflight/jitter; recent-drop recovery; degraded/shaping translation; anti-flap; real rebind; explicit union priority/checkpoint isolation preserved | H + D/Q | Partial/landed host: `discover` route scoring (17 lib + 3 main tests: cold prior, headroom, flags, drop decay, hysteresis/dwell, priority/isolation, real `Action::Rebind`/`Project`) and `port::union::score_connection_cost_us` (9 `union_test` tests) pass (`4f5ec162`); live aarch64 QEMU discovery/roaming/rebind gate passed twice with authenticated endpoint change driving `Action::Rebind`, fresh Noise reclaim-token refresh (`4f686e56`), single mount-ctl write (`1835d626`), observed `discover: roaming ...`, `rebound mount=1 ...`, `ROAM-OK`, `PRESENT-REV`, `GONE-REV`, and `ALL-OK` (§11) |
| **G11 scoped inference** | Authenticated principal-capability bridge from sealed transport; unauthenticated `uname` cannot select identity; anonymous cannot load/reset/enumerate foreign sessions; bounded sessions/prompt/output/tokens/admission; remote `/mnt/llm` and exported GPU scopes; local GPUI/display unchanged; synthetic fixtures only | H + D/Q where applicable | Partial/landed host: guardrail tests (6), VFS capability binding/fail-closed/isolation/limits/stale-policy tests (4), full `r9-infer` manifest (68 tests), compact 40-byte M4.3 bridge wire conformance, and `--serve` bridge+capability gating pass (`a6afc2da`, `5af95dce`, `be76fd4e`, `eddffe7a`); production `--serve --demo` CLI tests attach a real RemoteLlm capability, create a session over 9P, deny ExportedGpu scope, and fail closed on missing/tampered/wrong-key capabilities (`58d03c9e`, `bd75fd1b`, `7bcbf789`; `r9-infer` vfs 6, manifest 70; §11); exported-GPU hardware/QEMU venue pending |
| **G12 symmetric integration** | Two-node telemetry and filtering; three-persona shaping at `Q >= 2.2` or authenticated drop; live re-quota without reconnect/reissue; security-flood isolation; collector budget/quiescence; meshviz full scene | Q on x86_64 and aarch64 | Partial Q: aarch64 two-guest HVF gate passed twice (owner/auditor/denied personas, authorized live R9MS 96-byte row, denied probe, signed policy seq 1→2 reload on one held sealed session; `ba555e44`, `1616a6f3`; §10). x64 flake app registered but needs x86_64-linux venue. QEMU throttled shaping at Q≥2.2/authenticated drop, security-flood isolation, quiescence, and desktop window execution remain pending; host tests cover those semantics. |
| **G13 sustained load** | Ring/cache/meter/slot/atlas/collector pressure; malformed floods; reset/fallback/recovery; bounded memory/queues; network overhead; p50/p95/p99 timings; repeat checks | H + Q; F when authorized | Partial H+Q: `port` stress 4 tests and meshviz stress 4 tests pass (`414facea`); recorded host p50/p95/p99 and collector byte budgets in §10; host stress now asserts and reports per-probe network overhead percentiles (`bytes_p50/p95/p99=1384`, worst reservation `7988`; `63428c99`); a64 QEMU telemetry gate runs 1000-probe `meshviz --probe-soak` twice with latency/wire percentiles and policy_seq=2 (`b9b4536a`; §11); optional fleet/x64 QEMU pressure pending |
| **G14 physical** | Authorized network/SMP; Orange Pi CPU/VOP2; real/fail-closed Mali; scope-gated V3D; optional second-board/fleet/Venus evidence | P for named authorized venues | Pending venue/scope |
| **G15 hygiene** | All named tests registered; affected checks twice; native builds; docs/evidence accurate; zero unsafe additions; worktrees/logs bounded and pruned | H/P as applicable | Partial/landed host: port mesh/telemetry, compound, RBAC and union suites plus meshviz/r9-infer suites registered in `test-9p`/`test-user` (`59bd32c8`); named `mesh-telemetry-host` flake app/gate script registered (`520639dc`); meshviz/discover/r9-infer `xtask std` builds verified for x86_64 and aarch64 (`0f564efb`, `71ed5c00`); affected host set rerun; a64 QEMU telemetry gate flake app + two passing runs (§10); x64 QEMU app registered (`ba555e44`); M6 follow-up host repeat rounds 1/2, live discovery/rebind gate twice, and telemetry 1000-probe soak twice recorded in §11; full-gate native x64/desktop/fleet venue execution pending |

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
Named telemetry/RBAC/meshviz gate commands:
  nix run .#mesh-telemetry-host
  cargo xtask test-9p
  cargo xtask test-user
  cargo test --manifest-path sys/src/libstd_r9/examples/meshviz/Cargo.toml
  cargo test --manifest-path sys/src/libstd_r9/examples/discover/Cargo.toml
  cargo test --manifest-path sys/src/libstd_r9/examples/r9-infer/Cargo.toml
  cargo xtask std --arch x86-64 --program meshviz
  cargo xtask std --arch aarch64 --program meshviz
  nix run .#boot-r9-mesh-telemetry-a64
  nix run .#boot-r9-mesh-telemetry-x64   # x86_64-linux venue
  nix run .#boot-r9-desktop-a64          # includes A2-MESHVIZ/A2-MESHVIZ-WINDOW checks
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
| M5.1 production interactive meshviz | `0f564efb` | `cargo test --manifest-path .../meshviz/Cargo.toml`: 62 passed (app 4 incl. complete layout/prepaint/hitbox/text, idle zero draw, one `R9Window::draw_frame`, quiescence parsers/cancellation/resume suppression, collector lifecycle); full `r9-gpui` manifest 171 passed/1 ignored and `window_atlas` 2; `xtask std` meshviz x86_64/aarch64 built | Host/UI shell landed; QEMU/live-window venue pending |
| M5.2 route scoring/rebind recovery | `4f5ec162` | `discover` 17 lib + 3 main tests; `port --test union_test` 9; recent-drop decay, cold priors, flags/shaping, anti-flap dwell/hysteresis, explicit priority and checkpoint isolation, real `Action::Rebind`/`Project` | Host scoring/rebind action landed; QEMU venue pending |
| M5.3 scoped inference controls | `a6afc2da`, `3de4cf79`, `eddffe7a` | `r9-infer`: 68 tests (guardrail 6, vfs 4, full manifest); M4.3 compact capability wire roundtrip/tamper; `/mnt/llm` VFS fails closed without bridge/capability, ignores `uname`, isolates foreign sessions, enforces limits/stale policy; `--serve` requires verified bridge/capability | Host/VFS landed; exported-GPU/QEMU venue pending |
| M5.4 meshviz packaging/desktop/build wiring | `71ed5c00` | `r9-nixcfg`: 239 tests (pkgs 16); Nix/Rust catalog mirror updated for `meshviz`, desktop package set, `app.meshviz`; parity run 120/338/10/16 green; `cargo xtask std` meshviz/discover/r9-infer built for x86_64 and aarch64 | Host packaging/build wiring landed; image/desktop QEMU registration pending |
| M5.5 named gate registration | `520639dc` | `nix run .#mesh-telemetry-host` flake app/gate script registered; `cargo test -p xtask --lib test9p` 10 and `testuser` 11 passed; full affected host set rerun twice | Host legs/named host gate registered; symmetric QEMU/full-gate apps pending M6 |
| M5.5 gate registration hygiene | `59bd32c8`, `520639dc` | `cargo test -p xtask --lib test9p`: 10 passed; 33 default/scalar legs (66 specs) including `mesh_route_telemetry`, `local_ext_test`, `exportfs_rbac_reclaim`, `mesh_stats`, `quota_enforcer`; `testuser` 11 passed; named host gate script/flake app registered | Partial: host test legs and named host gate registered; symmetric QEMU/full-gate apps pending M6 |
| M6.0 live wiring and QEMU registration | `6b1a961b`, `cef2ad89`, `684712bb` | Live factotum extended-done identity/capability and signed `#m/ctl rbac[-hex]` stats policy loader (mesh tests 13); live relay deadline deduction/expiry wiring (`aead_p6c_forward` 9, `forward::tests` 1); meshviz `--window-once`/`--probe-once`/`--node`, image manifests (bootfs 173 members, x64 chain 86), desktop x64/a64 registration checks | Landed; QEMU gate wiring in `ba555e44` |
| M6.1 a64 two-node telemetry/RBAC/meshviz gate | `cc91a767`, `32e5e361`, `21b36036`, `ba555e44`, `1616a6f3` | `nix run .#boot-r9-mesh-telemetry-a64` kernel/image build; two passing guest runs via gate script with kernel store package (`target/gates/mesh-telemetry-a64-direct{,-2}`): owner `records=1 bytes=96 policy_seq=1`, auditor authorized row, denied `denied=1`, then same held B1 sealed session probes again after A loads signed `policy_seq=2` quota-policy revision (`policy_seq=2 iteration=2`); kernel stack fix (heap meter table/boxed session), volatile mode-0 replies, named-reply cap-token handle fix, canonical role-quota join fix | aarch64 HVF pass twice; x86_64 app registered but needs x86_64-linux venue; QEMU shaping/security-flood/quiescence/desktop execution pending |
| M6.2 stress/performance and host measurements | `414facea` | `cargo test -p port --test mesh_telemetry_stress -- --nocapture` 4 passed (host timings below); `cargo test --manifest-path .../meshviz/Cargo.toml --test stress -- --nocapture` 4 passed; `r9-rbac` lib 13 + membership 7 + quota 7, `r9term-proto` 40 + enrollment 9, port targeted suites green | Landed host measurements; QEMU/fleet load and final repeat sweep pending |
| M4.3/M5 follow-up relay/rebind/inference | `d9703dde`, `58d03c9e`, `bd75fd1b`, `7bcbf789`, `4f686e56`, `1835d626` | `aead_p6c_forward` 10 passed (two-hop chain: 1000 ms budget leaves 500 ms at origin after 200+300 ms residence; 800 ms budget expires at second hop with origin `deadlines` empty); `r9-infer` 70 tests incl. production `--serve --demo` CLI RemoteLlm attach/session-walk, ExportedGpu denial, missing/tampered/wrong-key fail-closed (`vfs` 6); `exportfs_rbac_reclaim` 24 passed incl. adoption requires fresh capability token; two `aead_loop` rebind/token tests passed; live aarch64 QEMU discovery/roaming/rebind gate 2/2 PASS (`target/gates/mesh-discovery-a64-m6-final{1,2}`; `ROAM-OK`, `PRESENT-REV`, `GONE-REV`, `ALL-OK`) | Landed host + aarch64 HVF QEMU; x64 QEMU, exported-GPU hardware venue, and optional fleet pending |
| M6.2 follow-up sustained soak/network budget | `63428c99`, `b9b4536a`, `8484118a` | `meshviz --probe-soak --probes 1000` in telemetry gate passed twice (`target/gates/mesh-telemetry-m6-soak-final{1,2}`: 1000/1000 ok, `policy_seq=2`, `bytes_per_probe=465`, `wire_p50/p95/p99=465`, `probes_per_s=945/919`, `p50_us=1244/1245`, `p95_us=1345/1354`, `p99_us=1816/2184`, `max_us=2467/2364`, close bytes 0); host stress network budget `bytes_p50/p95/p99=1384 worst_reservation=7988`; host repeat rounds 1/2 logs under `target/gates/mesh-telemetry-m6-followup-repeat/round{1,2}.log` | aarch64 HVF QEMU pass twice; host repeat 2/2; optional fleet/x64 QEMU pending |
| M6.3 docs/evidence | this ledger update | Commands, commits, QEMU captures, host/QEMU measurements, and limitations recorded in §10–§11; HowItWorks/UNSAFE-AUDIT/README updated | Updated; desktop/x64/fleet/physical remain pending |
| M2/M3/M4/M5/M6/M7 remainder | — | — | Pending: QEMU shaping/security/quiescence/desktop/x64 venue, final repeat sweep, M7 physical/scope gates |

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
  62 passed (app 4, wire 12, collector 9, probe 10, coverage_atlas 2, coverage_oracle 7, layout 7, view 11)
cargo test --manifest-path sys/src/libstd_r9/examples/discover/Cargo.toml
  17 lib + 3 main passed
cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml
  171 passed, 1 ignored (window_atlas 2)
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
  239 passed (171 + 32 + 13 + 6 + 16 + 1)
cargo test -p port --test union_test --test mesh_route_telemetry --test mesh_stats_namespace
  9 + 5 + 4 passed
cargo test -p xtask --lib test9p / testuser
  10 / 11 passed
cargo run -p xtask -- std --arch x86-64 --program meshviz
  target/std/x86_64/meshviz.elf built
cargo run -p xtask -- std --arch aarch64 --program meshviz
  target/std/aarch64/meshviz.elf built
cargo run -p xtask -- std --arch {x86-64,aarch64} --program {discover,r9-infer}
  both ELFs built for both architectures
cargo test --manifest-path tools/r9term/crates/r9term-proto/Cargo.toml
  lib 39 + mux 9 passed (EXT_DEADLINE and SOFT_MOUNT seal validation)
cargo test --manifest-path sys/src/libstd_r9/examples/meshsession/Cargo.toml
  lib 37 passed
cargo test --manifest-path sys/src/libstd_r9/examples/r9-9p/Cargo.toml
  106 passed (lib incl. extended compound client/volatility tests)
cargo test --manifest-path sys/src/libstd_r9/examples/r9-infer/Cargo.toml
  full manifest passed (68 tests: guardrail 6, vfs 4; existing vfs/model/pipeline/etc passed)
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
- No p50/p95/p99 performance, network-byte budget, memory-footprint measurement, QEMU boot, or full gate was run in this slice. Static capacities are documented in code/decisions and test assertions; measured resource/performance evidence remains required by G13/G15. Native `cargo xtask std` builds for meshviz, discover, and r9-infer succeeded for x86_64 and aarch64.
- Repeat verification: the full host affected command set was run twice after final integration with identical pass results (round 1 and round 2), including Rust/Nix parity (120 positive / 338 negative / 10 fleet nodes / 16 fleet traps, flake check green). Raw logs were kept under `target/gates/mesh-telemetry/repeat/round{1,2}.log` (ignored build output outside the committed tree).
- Worktree state: three execution worktrees were created within budget (integration, kernel, meshviz); kernel and meshviz commits are reachable from the integration branch and the completed worker worktrees were pruned after their merged branches remained intact. Branches are retained pending owner acceptance.
- M4.3 adds `r9term-proto::mux` `EXT_DEADLINE` parsing/encoding and caller-set `SOFT_MOUNT` flags, standalone `meshviz::probe` sealed `9P2000.aead` client/live transport (bounded 64 in-flight ops, worker per op, active close cancellation with pre-ack/framing byte accounting, teardown bytes logged separately, zero emissions after acknowledgement), and an authenticated inference principal-capability bridge using the frozen domain/keyed-BLAKE3 canonical layout. Host tests drive a real Unix socketpair sealed server and blocked-read cancellation; no live QEMU or multi-hop relay wiring was exercised.
- M5.1–M5.5 add the interactive `R9Platform`/`R9Window` meshviz shell with `FramePipeline` layout/prepaint/hitboxes/shared-atlas text, one `draw_frame` per scheduled frame, `/dev/winid`+`/dev/wctl`+`vdesk`/`vdeskmap` quiescence (fail-closed), live probe factory wiring, route scoring with decayed drops/hysteresis and `Action::Rebind`, capability-bound `/mnt/llm` VFS controls, meshviz catalog/desktop registration, and the `mesh-telemetry-host` named flake gate. Host evidence covers `r9-gpui` 171/1 ignored, meshviz 62, discover 20, r9-infer 68 (guardrail 6, vfs 4), r9-nixcfg 239, parity 120/338/10/16 green, port union/route/namespace suites, xtask test9p/testuser registration tests, and native `xtask std` builds for meshviz/discover/r9-infer on x86_64 and aarch64. No symmetric QEMU boot, live two-node telemetry, three-persona shaping, live re-quota, or physical evidence was run; those remain M6/M7 gates.
- At the time of this 2026-12-26 slice, pending work remained: live relay deadline wiring, live stats policy/session wiring, M6 symmetric x86_64/aarch64 two-node telemetry/RBAC/meshviz QEMU gates, stress/performance measurements and repeat verification, HowItWorks/UNSAFE-AUDIT updates, and M7 authorized physical evidence. §10–§11 record the M6 follow-up evidence (live wiring, a64 QEMU gate, host stress measurements and repeats, live route-rebind gate, 1000-probe soak, and network-overhead budgets); x64 QEMU/remaining QEMU scenarios and M7 physical/scope gates remain pending. Mali remains fail-closed and Raspberry Pi/V3D remains scope-pending.

## 10. M6 integrated evidence (2026-12-27)

### M6.1 aarch64 two-node QEMU gate (Q)

Command family (aarch64-darwin host, QEMU 11.1.2, HVF):

```text
nix run .#boot-r9-mesh-telemetry-a64
# after the kernel store package was built, the same gate script was run twice:
R9_KERNEL_PKG=/nix/store/wihdkdc5cl23dvqfwrvjim9b06ly65f7-r9-kernel-virt-wip \
R9_ROOT="$PWD" R9_GATE_OUT="$PWD/target/gates/mesh-telemetry-a64-direct" \
  bash nix/gates/mesh-telemetry-a64.sh
R9_KERNEL_PKG=/nix/store/wihdkdc5cl23dvqfwrvjim9b06ly65f7-r9-kernel-virt-wip \
R9_ROOT="$PWD" R9_GATE_OUT="$PWD/target/gates/mesh-telemetry-a64-direct2" \
  bash nix/gates/mesh-telemetry-a64.sh
```

Result: **2/2 PASS**. Captures are retained under
`target/gates/mesh-telemetry-a64-direct/node-{a,b}.{log,out}` and
`target/gates/mesh-telemetry-a64-direct2/node-{a,b}.{log,out}` (ignored build
output). The bootfs image was 173 members with `meshviz` staged; the signed
R9RBAC02 policy files were compiled from `gates/mesh/rbac-telemetry.nix`
(seq 1, telemetry quota profile) and `gates/mesh/rbac-telemetry-v2.nix`
(seq 2, quota revision; later renamed `rbac-telemetry-requota.nix`) with the
same domain/trust key.

Observed guest assertions on both runs:

- Owner persona `local:1001` (telemetry role): `meshviz --probe-once --live
  '169.254.9.1!564' --domain mesh --node ...` printed
  `meshviz: probe-once endpoint=169.254.9.1!564 records=1 bytes=96 shaping=0
  policy_seq=1 iteration=1 request_wire=275 response_wire=427` and
  `meshviz: probe-close bytes=0`.
- Auditor persona `local:1002` (`DELEGATE`): authorized probe returned a live
  R9MS row (`records=1 bytes=96 policy_seq=1`) and closed cleanly.
- Denied persona `local:1003` (guardrail-deny role): `--expect-denied` printed
  `meshviz: probe-once endpoint=169.254.9.1!564 denied=1 close_bytes=0`.
- Live signed-policy reload: B1 opened one held sealed session, probed under
  `policy_seq=1`, A then loaded the seq-2 signed policy with
  `rbac-hex /tmp/policy2.hex ...` (`REQUOTA-OK`), B released the held
  connection, and the same connection probed again and printed
  `records=1 bytes=96 shaping=0 policy_seq=2 iteration=2 request_wire=183
  response_wire=282` before `probe-close bytes=0`. No reconnect or fid
  reissue occurred between iterations.
- A captured four `mesh: incoming call accepted` events and no panic/UART-loss
  patterns; the host gate verifies both A and B exit status and captures.

Evidence limits: this proves real aarch64 QEMU sealed transport, live
factotum-derived identity, RBAC allow/deny filtering, and signed policy-seq
reload on a held session; it does **not** prove Q≥2.2 throttled shaping,
authenticated-drop floor behavior, security-flood isolation under load,
collector quiescence cancellation, x86_64 QEMU execution, or physical display.
Those remain distinct gates and host tests cover their semantics (`meshviz`
collector/app, `port` stress/lattice suites). The x86_64 gate app is registered
as `boot-r9-mesh-telemetry-x64` under `x86_64-linux`; the current host is
`aarch64-darwin`, so it was not executed here.

Additional M6 fixes validated by host regressions and the gate:

- `cc91a767`: heap-backed `PrincipalMeterTable` and boxed `ExportSession`
  remove 65,600-byte live kernel stack frames; volatile replies now report
  `granted_mode=0`/no lease (`aead_p5a_lease` 6 passed).
- `83bc9a1d`: canonical quota role-join accumulator/unlimited absorbing fix
  (`r9-rbac` quota 7 passed) so a single quota-bearing role resolves to its
  declared profile id.
- `32e5e361`: named reply `Rattach/Rwalk/Ropen/Rcreate/Rcompound` may carry
  `EXT_CAP_TOKEN` with a stateful handle; non-named frames still reject it
  (`r9term-proto` 40 + enrollment 9 passed).
- `21b36036`, `1616a6f3`: meshviz `--node`, `--expect-denied`, `--repeat`,
  `--wait-file`, `shaping=`/`policy_seq=` probe output and gate release fix.

### M6.2 host stress/performance measurements (H)

Named commands and results (single host run; timings are measured on this
aarch64-darwin host, not universal TCG guarantees):

```text
cargo test -p port --test mesh_telemetry_stress -- --nocapture
  4 passed
  codec_r9ms_roundtrip n=4000 p50=83ns p95=125ns p99=208ns max=11083ns
  rate_ring_snapshot n=4000 p50=83ns p95=125ns p99=125ns max=209ns
cargo test --manifest-path sys/src/libstd_r9/examples/meshviz/Cargo.toml --test stress -- --nocapture
  4 passed
  collector_step_8rows n=1800 p50=1208ns p95=2542ns p99=5000ns max=58750ns
  collector_wire snapshots=600 actual_bytes=830400 reserved_bytes=9585600
    per_snapshot=1384 worst_reservation=7988
  scene_build_12nodes_24edges n=200 p50=4009083ns p95=4260917ns
    p99=5108459ns max=5184667ns
```

Additional M6 host suites: `cargo test -p port --test
exportfs_rbac_reclaim --test mesh_stats_namespace --test quota_enforcer
--test aead_p5a_lease` -> 23 + 4 + 7 + 6 passed;
`cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml` -> 13 + 7 + 7
passed; `cargo test --manifest-path
tools/r9term/crates/r9term-proto/Cargo.toml` -> 40 + 9 passed; `meshviz`
manifest -> 66 tests total per manifest run after the new flags (app 4, wire
12, collector 9, probe 10, coverage_atlas 2, coverage_oracle 7, layout 7,
view 11, stress 4).

Stress tests cover bounded ring/cache/meter/slot/atlas/collector pressure,
malformed input floods, reset/fallback/recovery, and bounded queues/state;
they do not replace QEMU/fleet sustained load, network-overhead percentile
budgets, or physical measurements. Those remain G13/M7 limits.

### Desktop registration gate attempt (Q, partial)

`nix run .#boot-r9-desktop-a64` was attempted to execute the newly wired
`A2-MESHVIZ`/`A2-MESHVIZ-WINDOW` checks. Reaching the boot required fixing
pre-existing build/boot prerequisites: `c40b71ae`/`402918c7` synced standalone
`r9-rebuild`/`inst` lockfiles with the `r9-rbac` path dependency; `3e02cdf2`
initialized the required `NodeSpec.rbac` field in the installer wizard;
`e9d0d9f4` staged `ramfs` in both desktop-base manifests for the shared boot
`/tmp` overlay; `bae56ea6` set `installerMode = "none"` on the configured
desktop venues. The aarch64 image then built, the guest installed `gen-0001`,
started the supervisor/desktop activation, and reached `r9-system: ready
gen-0001` at 14.3s on HVF. The gate tail then stopped at the pre-existing D-29
font fixture expectation (`tiny-primary.ttf` absent from the current real
Nerd-Font generation) before invoking `check-a2.rc`. Therefore
`A2-MESHVIZ`/`A2-MESHVIZ-WINDOW` were wired and the meshviz binary is in the
desktop closure (`meta.json` closure includes `meshviz` and bootfs/chain
images include 173/86 members), but runtime window-check execution remains
pending until the unrelated desktop tail font expectation is reconciled.

Final affected host repeat (rounds 1 and 2, identical pass results; logs under
`target/gates/mesh-telemetry-m6-repeat/round{1,2}.log`):
`cargo test -p port --test mesh_telemetry_stress --test exportfs_rbac_reclaim
--test mesh_stats_namespace --test quota_enforcer --test aead_p5a_lease
--test aead_p6c_forward --test aead_semantics --test aead_exportfs --test
mesh_stats` -> 4 + 23 + 4 + 7 + 6 + 9 + 15 + 6 + 8 passed;
`cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml` -> 13 + 7 + 7;
`cargo test --manifest-path tools/r9term/crates/r9term-proto/Cargo.toml`
-> 40 + 9; meshviz manifest -> 66; `cargo test -p xtask --lib test9p` -> 10;
`testuser` -> 11; `cargo xtask std --arch x86-64 --program meshviz` built.

## 11. M4.3/M5/M6.2/M6.3 follow-up evidence (2026-12-27)

### 11.1 Live discovery, roaming, and route-rebind QEMU gate (Q)

Kernel/image basis: final aarch64 kernel built with
`cargo xtask build --arch aarch64 --config virtshell` (installed as
`target/kernel-debug/kernel-virt.elf` with the virt DTB), and bootfs image
sha256 `751fa8b25fc628c354b74a6749fe5f5c1fc7fa020675703fe4e4ee0474b80850`
(173 members) built by the first gate run's `cargo xtask image --arch aarch64
--image bootfs`. Repeat runs reused that exact image via the new `R9_INITRD`
gate-script seam (`8484118a`), avoiding an unrelated rebuild while exercising
the same kernel/bootfs.

Commands (aarch64-darwin, QEMU 11.1.2, HVF):

```text
cargo xtask build --arch aarch64 --config virtshell
R9_KERNEL_PKG="$PWD/target/kernel-debug" R9_ROOT="$PWD" \
  R9_GATE_OUT="$PWD/target/gates/mesh-discovery-a64-m6-final1" \
  bash nix/gates/mesh-discovery-a64.sh
R9_INITRD="$PWD/target/images/aarch64/bootfs.paq" \
  R9_KERNEL_PKG="$PWD/target/kernel-debug" R9_ROOT="$PWD" \
  R9_GATE_OUT="$PWD/target/gates/mesh-discovery-a64-m6-final2" \
  bash nix/gates/mesh-discovery-a64.sh
```

Result: **2/2 PASS**. Captures are retained under
`target/gates/mesh-discovery-a64-m6-final{1,2}/node-{a,b}.{log,out}`.
Observed on both runs:

- `discover: roaming node=<anode> endpoint=169.254.9.11!564`
- `discover: rebound mount=1 node=<anode> fd=8`
- `ROAM-OK` (the held `/n/remote` mount survives the live rebind),
  `PRESENT-REV`, then after CRL revocation `GONE-REV`, and `ALL-OK`.
- Node A accepted four authenticated connections (mount, two discovery dials,
  rebind) with no panic, unhandled interrupt, or UART RX loss.

Root cause and fixes validated by this gate:

- `4f686e56`: `ExportSession::adopt_transport` binds the fresh Noise `done`
  capability token to the adopted session, and `plain_reclaim` requires that
  token. The client now captures `factotum.cap_token()` during the fresh
  rebind exchange, refreshes every live fid token through
  `Mnt::refresh_reclaim_tokens` (`SealedHandles::refresh_tokens`), and only then
  replays `Treclaim`. Host regressions:
  `exportfs_rbac_reclaim` 24 passed (including
  `plain_reclaim_after_adoption_requires_the_fresh_capability_token`, which
  refuses the stale token and accepts the fresh one), plus
  `aead_loop_noise_rebind_without_capability_token_preserves_reclaim_tokens`
  and `sealed_handles_refresh_reclaim_tokens_updates_only_live_fids`.
- `1835d626`: `discover` tried `/dev/mnt/ctl`, then retried the same
  `rebind` on `#m/ctl` after a write error, replaying a plain `Tversion` on a
  connection already in the sealed state. `write_mnt_ctl` now falls back only
  when opening the first alias fails and returns the actual write error.

Evidence limit: this proves live aarch64 HVF route change → mount rebind
preserving `/n/remote` and `/srv` plus CRL revocation; it does not prove
x86_64 QEMU, fleet behavior, or physical hardware.

### 11.2 Multi-hop relay and scoped-inference production-path coverage (H)

- `d9703dde` adds `relay_chain_deducts_each_hop_and_drops_expired_before_origin`
  to `port/tests/aead_p6c_forward.rs`. `cargo test -p port --test
  aead_p6c_forward` -> **10 passed**. With two live `ForwardVfs` hops, a
  1000 ms relative budget arrives at relay1@1000, leaves relay1@1200
  (200 ms residence), leaves relay2@1500 (300 ms more), and reaches the
  origin VFS as 500 ms; an 800 ms budget leaves 600 ms at relay1 and expires
  at relay2 before any origin deadline is set. The chain session is also the
  real `UpstreamExportClient`/`ForwardVfs` forwarding path.
- `58d03c9e`, `bd75fd1b`, `7bcbf789` add production `r9-infer --serve --demo`
  CLI coverage in `tests/vfs.rs`:
  `serve_cli_accepts_remote_capability_wire_and_rejects_exported_gpu_scope`
  spawns `CARGO_BIN_EXE_r9-infer` with a real 32-byte bridge key and 40-byte
  capability, attaches and walks a remote `cli-session` over 9P, and fails
  closed for an `ExportedGpu` capability with a permission/scope `Rerror`.
  `serve_cli_fails_closed_without_an_authentic_capability` verifies missing,
  MAC-tampered, and wrong-bridge-key capabilities exit nonzero without
  serving. `cargo test --manifest-path .../r9-infer/Cargo.toml` -> **70
  passed** (`tests/vfs.rs` 6). Exported-GPU hardware/QEMU venue remains
  pending; Mali stays fail-closed and Raspberry Pi/V3D remains scope-pending.
- Optional 12-node minimega/fleet venue was **not run** in this slice; no
  fleet evidence or fleet performance/security claim is recorded.

### 11.3 M6.2 QEMU sustained soak and host network-overhead budgets (Q + H)

Telemetry gate command (same kernel package and bootfs image; `R9_INITRD`
reused for repeat):

```text
R9_INITRD="$PWD/target/images/aarch64/bootfs.paq" \
  R9_KERNEL_PKG="$PWD/target/kernel-debug" R9_ROOT="$PWD" \
  R9_GATE_OUT="$PWD/target/gates/mesh-telemetry-m6-soak-final1" \
  bash nix/gates/mesh-telemetry-a64.sh
# repeated identically into .../mesh-telemetry-m6-soak-final2
```

Result: **2/2 PASS** (captures
`target/gates/mesh-telemetry-m6-soak-final{1,2}/node-{a,b}.{log,out}`).
Each run still passes owner/auditor probes, denied persona, and live signed
policy reload on the held session (`policy_seq=1 iteration=1` →
`policy_seq=2 iteration=2`), then runs 1000 sequential probes on a sealed
session with the new policy:

```text
run 1: meshviz: probe-soak endpoint=169.254.9.1!564 probes=1000 ok=1000
  records=1 last_bytes=96 shaping=0 policy_seq=2 request_bytes=183092
  response_bytes=282145 bytes_per_probe=465 wire_p50=465 wire_p95=465
  wire_p99=465 probes_per_s=945 p50_us=1244 p95_us=1345 p99_us=1816 max_us=2467
run 2: ... probes=1000 ok=1000 records=1 last_bytes=96 shaping=0 policy_seq=2
  request_bytes=183092 response_bytes=282145 bytes_per_probe=465 wire_p50=465
  wire_p95=465 wire_p99=465 probes_per_s=919 p50_us=1245 p95_us=1354
  p99_us=2184 max_us=2364
meshviz: probe-close bytes=0   (both runs)
```

Host repeat sweep (two full rounds; logs under
`target/gates/mesh-telemetry-m6-followup-repeat/round{1,2}.log`):

```text
cargo test -p port --test mesh_telemetry_stress -- --nocapture  -> 4 passed
  round 1: codec_r9ms_roundtrip n=4000 p50=42ns p95=84ns p99=166ns max=11875ns
           rate_ring_snapshot n=4000 p50=42ns p95=84ns p99=84ns max=7459ns
  round 2: codec_r9ms_roundtrip n=4000 p50=42ns p95=84ns p99=167ns max=85500ns
           rate_ring_snapshot n=4000 p50=42ns p95=84ns p99=125ns max=167ns
cargo test --manifest-path sys/src/libstd_r9/examples/meshviz/Cargo.toml --test stress -- --nocapture -> 4 passed
  round 1: collector_step_8rows n=1800 p50=1000ns p95=2000ns p99=5083ns max=51875ns
           scene_build_12nodes_24edges n=200 p50=4450792ns p95=5387834ns p99=6772167ns max=7170208ns
  round 2: collector_step_8rows n=1800 p50=1084ns p95=2875ns p99=5292ns max=59334ns
           scene_build_12nodes_24edges n=200 p50=4499375ns p95=4995750ns p99=6360875ns max=6779875ns
  both: collector_wire snapshots=600 actual_bytes=830400 reserved_bytes=9585600
        per_snapshot=1384 worst_reservation=7988
        collector_network_budget probes=600 bytes_p50=1384 bytes_p95=1384
        bytes_p99=1384 worst_reservation=7988  (assert p99 <= worst reservation)
cargo test -p port --test exportfs_rbac_reclaim --test mesh_stats_namespace \
  --test quota_enforcer --test aead_p5a_lease --test aead_p6c_forward \
  --test aead_semantics --test aead_exportfs --test mesh_stats
  -> 24 + 4 + 7 + 6 + 10 + 15 + 6 + 8 = 80 passed (both rounds)
cargo test -p port --lib aead_loop targeted rebind/token tests -> 3 passed (both rounds)
cargo test --manifest-path .../r9-infer/Cargo.toml -> 70 passed (both rounds)
cargo test --manifest-path .../discover/Cargo.toml -> 20 passed (both rounds)
cargo test --manifest-path .../meshviz/Cargo.toml -> 66 passed (both rounds)
cargo test --manifest-path .../r9-rbac/Cargo.toml -> 13 + 7 + 7 passed (both rounds)
cargo test --manifest-path .../r9term-proto/Cargo.toml -> 40 + 9 passed (both rounds)
cargo test -p xtask --lib test9p -> 10 passed; testuser -> 11 passed (both rounds)
```

Evidence limits: measurements above are from this Apple M5 Max
aarch64-darwin host and aarch64 HVF QEMU; they are not universal TCG,
x86_64, fleet, or physical guarantees. Optional fleet/minimega was not run;
desktop `A2-MESHVIZ`/`A2-MESHVIZ-WINDOW` runtime remains blocked at the unrelated
D-29 font fixture; QEMU throttled shaping at `Q>=2.2`/authenticated drop,
security-flood isolation, collector quiescence cancellation, and x86_64 QEMU
remain open gates. M7 physical/V3D/Mali claims remain separate; Mali stays
fail-closed and Raspberry Pi/V3D remains scope-pending.
