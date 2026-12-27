# Mesh Telemetry, RBAC, R9MS, and Meshviz — Verification Ledger

**Current status:** planning package; implementation not started
**Code status:** no rate ring, GCRA, quota profile, R9MS service, collector, or meshviz exists in the baseline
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
| **G0 baseline/contracts** | Current OBIN, RBAC, mesh/QID, transport, full-scene and active-worktree maps; owner-approved policy/coherent-record direction; RED vertical slices | H + recorded baseline | Not started |
| **G1 rate ring** | Exact 960 ms math; warm-up; independent RX/TX active fallback; idle/backward time; paused-writer ABA; rotation stress; exact inflight retirement; recent authenticated drops; minimum-RTT epoch; fixed size/alignment/memory | H + targeted Miri-scale interleavings | Not started |
| **G2 wire ABI** | 64/96 golden vectors; typed flag conversion; Q8 nearest values; system `0xFF`/real anonymous identity; checked policy seq; every truncation; bad magic/pad/flags/enum; exact table length; text parity and resumable reads | H + D golden vectors | Not started |
| **G3 compound transport** | Compound OBIN remains binary; ASCII control; trailing-clunk volatility; soft-mount/deadline bytes; relay deduction/expiry; real clocks; actual wire-byte accounting; existing OBIN regressions | H + D | Not started |
| **G4 RBAC/config/admin** | R9RBAC01 compatibility; versioned quota vectors; malformed sections; five-tier lattice; provider/anon ceilings; deterministic interning/signing; canonical nixcfg parity; lossless domctl CST/explain; full-u64 live fencing across `u32::MAX` and `2^32` without stale-generation acceptance | H + real `nix eval` parity | Not started |
| **G5 feedback/GCRA** | Independent model; oversize/zero/unlimited; cold authenticated drop; Q/J/BDP boundaries including jitter gap; wide ratios; coherent two-tick publication; stale-writer rejection; cancellation/debt rebase; Q8 quantization without exact-inverse claims | H | Not started |
| **G6 identity/enforcement** | Verified provider identity; eight-byte wire handle unchanged; full-u64 FidMeta/FidAction/lease/cache generations; stable debt; anonymous parent ceiling; byte/IOPS/FID rollback; short reads; early admission; deferred exact-once pace/flush/teardown; control progress; replacement credit agreement; zero-credit wakeup | H + D | Not started |
| **G7 R9MS namespace** | Nonconflicting QIDs; owner/auditor/deny/provider/anon/system rows; no unauthorized directory leak; one policy generation per snapshot; volatile unpadded fresh reads; stable aligned pagination; current shaping; slot exhaustion | H + D; Q at M6 | Not started |
| **G8 collector** | First-probe and resume budgets; actual-byte debt; single flight; strict >80-record pagination; multi-link/drop history; per-target denial; dynamic add/remove; queued invalidation plus active in-flight close with retransmission/timer suppression; zero telemetry emissions after cancellation acknowledgement within 250 ms; no resume burst; bounded channels/history/state | H + D/Q | Not started |
| **G9 meshviz/inspector** | Coverage sprite clips/order/pixels/atlas lifetime; shaping/degraded transitions; four base/elastic values; Member metadata immunity; regime/policy/Q8/provenance; empty graph chrome; stale-node removal; deterministic scene oracle; idle skip; one draw/present | H + D/mock backends; Q at M6 | Not started |
| **G10 routing** | Cold priors; inflight/jitter; recent-drop recovery; degraded/shaping translation; anti-flap; real rebind; explicit union priority/checkpoint isolation preserved | H + D/Q | Not started |
| **G11 scoped inference** | Authenticated principal-capability bridge from sealed transport; unauthenticated `uname` cannot select identity; anonymous cannot load/reset/enumerate foreign sessions; bounded sessions/prompt/output/tokens/admission; remote `/mnt/llm` and exported GPU scopes; local GPUI/display unchanged; synthetic fixtures only | H + D/Q where applicable | Not started |
| **G12 symmetric integration** | Two-node telemetry and filtering; three-persona shaping at `Q >= 2.2` or authenticated drop; live re-quota without reconnect/reissue; security-flood isolation; collector budget/quiescence; meshviz full scene | Q on x86_64 and aarch64 | Not started |
| **G13 sustained load** | Ring/cache/meter/slot/atlas/collector pressure; malformed floods; reset/fallback/recovery; bounded memory/queues; network overhead; p50/p95/p99 timings; repeat checks | H + Q; F when authorized | Not started |
| **G14 physical** | Authorized network/SMP; Orange Pi CPU/VOP2; real/fail-closed Mali; scope-gated V3D; optional second-board/fleet/Venus evidence | P for named authorized venues | Pending venue/scope |
| **G15 hygiene** | All named tests registered; affected checks twice; native builds; docs/evidence accurate; zero unsafe additions; worktrees/logs bounded and pruned | H/P as applicable | Not started |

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
| M0 contracts | TBD | TBD | Not started |
| M1 scaffolding/primitives/fixtures | TBD | TBD | Not started |
| M2 feedback/transport/config/UI fixtures | TBD | TBD | Not started |
| M3 instrumentation/quota/admin/collector | TBD | TBD | Not started |
| M4 enforcement/service/live probe | TBD | TBD | Not started |
| M5 production UI/routing/inference/registration | TBD | TBD | Not started |
| M6 symmetric/stress/repeat checks | TBD | TBD | Not started |
| M7 authorized physical | TBD | TBD | Pending venue/scope |

## 8. Current planning validation

- Three read-only codebase mappings were used to align the package with actual current paths and APIs.
- No implementation, build, QEMU, fleet, physical test, or model download was run for this planning package.
- Existing full-scene host evidence is a reusable baseline only; it is not meshviz evidence.
- Existing unrelated dirty files and worktrees are outside this program and must not be cleaned or committed incidentally.
