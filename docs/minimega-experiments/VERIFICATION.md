# Unified Minimega Experiments — Verification Ledger

**Current status:** M1 infrastructure is integrated and host-checked. M2.1 `control.native-cc` is **C-GREEN twice on aarch64** and **blocked on x86_64** by `venue_missing:x86_64-native`. M2.2 `perm.pair-share` and M2.3 `disc.relay-flood` still fail closed on named prerequisites; follow-up commits `663294c3`, `e579476d`, `4adfc3e5`, `d875ff13`, `28b1a7b3` (merged `4094fac7`, `62d87731`, `9df7fdd0`, `c70f8227`) added discover relay shim/duplicate/multi-interface handling including raw 208/shimmed 248 UDP reader support, launcher signing-feed validation, node pre-activation sysname writes, and auxtools/9pcon package inclusion; the AEAD Fossil client/server, per-run credential/network provisioning, updated wire probes, fresh image rebuilds, and fresh live acceptance runs remain outstanding. M2.4 is not passed and M3–M6 are not started.

**Scenario count:** 67 accepted source experiments plus `control.native-cc`

**Tested integration commit:** `df6263a63cd7349ea7a1c4395bf12338bacc3425` (`feat/minimega-experiments`, clean tracked tree, not pushed).

**Next gate:** restore an x86_64-native venue and the named production prerequisites for the two vertical slices before the M2.4 owner gate and broad scenario conversion.

This ledger records evidence, not aspirations. Existing host tests, standalone QEMU gates, and the completed legacy kernel-banner smoke are separate evidence classes and do not satisfy any row below.

## 1. Evidence classes

| Class | Venue | Proves | Does not prove |
|---|---|---|---|
| **H — host** | Unit, golden, schema, registry, runner, and mock tests | Codecs, generation, lifecycle logic, failure aggregation, fixture oracles | Native minimega interoperability or live guest behavior |
| **C — native cc** | Actual pinned minimega connected to r9-cc | RON/gob handshake, native commands/files/responses/reconnect | Any higher-level experiment's functional assertions |
| **M — minimega functional** | Named native aarch64 or x86_64 minimega run | Booted multi-node behavior and required functional assertions at that venue | Other architectures, unsupported capabilities, physical hardware, or universal performance |
| **B — benchmark** | Measured minimega run with recorded venue budget | Timing/FPS/throughput/percentiles and specification-target comparison | Functional correctness or portable timing guarantees |

Never promote H, C, standalone QEMU, or B evidence to M functional evidence. A benchmark miss is reported separately from a functional failure until a venue budget is approved.

## 2. Acceptance matrix

| Gate | Required evidence | Status |
|---|---|---|
| **G1 registry/contracts** | All 67 IDs plus control registered once; explicit nonempty suites; retired entries have no apps; schema and collision tests pass | **PASS (H)** — `70e28b9a`, registry/guest/schema checks pass (68 experiments, 22 suites, 14 retired rows, 4 schemas) |
| **G2 native protocol** | RON/gob golden vectors and malformed/version tests; native command/file/response unit tests | **PASS (H)** — `a0c5ca75`, `56315fe7`, `cb2ac0db`; `r9-cc` host tests pass |
| **G3 topology/images** | Rendered aarch64/x86_64 `.mm`; unique disks; native backchannel; reproducible role images; namespace cleanup; no global clear | **PARTIAL** — H rendering/contract tests pass; aarch64 single-node and 4/5-node live boots succeeded; x86 images not built or live-tested; node `/dev/sysname` boot activation gap observed by pair-share |
| **G4 Nix surface** | Every individual/2x/suite/plan app evaluates lazily; router/list/doctor works; no missing or empty selection | **PASS (H)** — `04a13cae`, `78c31b1c`, `9224dcc5`; mm plan/Nix tests pass |
| **G5 native cc smoke** | `control.native-cc` C evidence twice on both native targets, including binary/large transfer, exec/background/kill/reconnect | **BLOCKED** — aarch64 **2/2 C-GREEN**; x86_64 blocked by `venue_missing:x86_64-native` |
| **G6 permission vertical** | `perm.pair-share` M evidence twice on both targets through native `vm cc` | **BLOCKED** — live aarch64 probe red; assertions blocked by missing 9P client/mesh network/mesh identity and node-identity mismatch; no PASS claim |
| **G7 discovery vertical** | `disc.relay-flood` M evidence twice on both targets using the four-node topology | **BLOCKED** — live aarch64 probe red; all four nodes fail with `missing-required-leg:...:mesh-id-key:mesh-peer-key`; production relay hop-limit/drop behavior still absent; no PASS claim |
| **G8 core suites** | Permissions, discovery, cpusrv, domctl-rbac, and roadssrv functional matrix | Pending — M2.4 not passed |
| **G9 migration** | M8-C1…C8 with all required legs, both C2 halves, actual C3 rollback, C4/C6 drivers, mandatory C7, and both PCAP checks | Pending — not started |
| **G10 advanced suites** | GPUI, fleet, VM, inference, and telemetry functional evidence or named owner-approved production blockers without pass claims | Pending — not started |
| **G11 repeat/matrix** | Every supported functional experiment GREEN twice on each native target; every suite aggregates all failures | Pending — not started |
| **G12 benchmarks** | Original timing/FPS/throughput targets and measured p50/p95/p99 reported separately with venue identity | Pending — no benchmark runs claimed |
| **G13 documentation/hygiene** | Scattered drivers replaced by registry links; actual docs/evidence; no unrelated changes; worktrees/artifacts pruned | **PARTIAL** — docs updated; superseded evidence pruned; four worktrees retained (integration, cc, scenarios, main) |

## 3. Command surface

The generated app surface exists (`mm`, `mm-list`, `mm-doctor`, individual/2x/suite/plan apps). Live and preflight evidence below was produced directly through `gates/minimega/runner/cli.py` against the pinned Lima venue:

```sh
# control.native-cc, aarch64, fresh 2x run at tested commit df6263a6
python3 gates/minimega/runner/cli.py run control.native-cc --arch aarch64 \
  --venue lima:minimega-arm64 --evidence-root target/minimega --attempts 2 --output json

# control.native-cc, x86_64 preflight blocker on this arm64 host
python3 gates/minimega/runner/cli.py run control.native-cc --arch x86_64 \
  --venue auto --evidence-root target/minimega --output json
python3 gates/minimega/runner/cli.py doctor --arch x86_64 --output json

# diagnostic vertical probes on aarch64 with an explicit temporary registry override
# (sha256 f175f340b988b8a98d24c36d8895c21ec058370cb01efb35d79bccd3f9dc51be),
# leaving tracked gates/minimega/registry.nix unchanged
python3 gates/minimega/runner/cli.py run disc.relay-flood --arch aarch64 \
  --venue lima:minimega-arm64 --evidence-root target/minimega \
  --registry <tmp>/registry-probe.json --output json
python3 gates/minimega/runner/cli.py run perm.pair-share --arch aarch64 \
  --venue lima:minimega-arm64 --evidence-root target/minimega \
  --registry <tmp>/registry-probe.json --output json
```

The temporary registry JSON was generated from `nix eval --json --file gates/minimega/registry.nix` and marks only `control.native-cc` as `green` and `perm.pair-share`/`disc.relay-flood` as `runnable` so the runner executes those drivers. The tracked registry remains `control.native-cc = runnable`, `perm.pair-share = defined`, `disc.relay-flood = defined`. The probe results are blocked/red diagnostics, not registry green claims.

Record the exact realized commands if naming differs. Do not invent alternate app names in evidence.

## 4. Evidence layout

Each attempt writes only to its owned run directory:

```text
target/minimega/<experiment>/<run-id>/
  experiment.json
  topology.mm
  images.json
  runner.log
  cc-responses/
  serial/
  pcaps/
  guest-results/
  result.json
  summary.md
```

Suites add an ordered `summary.tsv`, `summary.md`, and final nonzero status if any selected member failed. Each `-2x` attempt has a distinct run directory and independent namespace/disks. Upload only allowlisted logs, metadata, plans, responses, captures, and summaries; do not upload writable disks or generated private keys.

### Final retained evidence (tested commit `df6263a6`)

| Experiment / arch | Run directory | Result |
|---|---|---|
| `control.native-cc`, aarch64 attempt 1 | `target/minimega/control.native-cc/20261227T201334Z-aarch64-a1-cf3fbc` | **green** (C) — all A1–A5 and required legs pass |
| `control.native-cc`, aarch64 attempt 2 | `target/minimega/control.native-cc/20261227T201715Z-aarch64-a2-de866b` | **green** (C) — all A1–A5 and required legs pass |
| `control.native-cc`, x86_64 | `target/minimega/control.native-cc/20261227T201332Z-x86_64-a1-c5f3fd` | **blocked** — `venue_missing`; doctor missing `venue_missing:x86_64-native` |
| `disc.relay-flood`, aarch64 (probe) | `target/minimega/disc.relay-flood/20261227T202059Z-aarch64-a1-bae1ba` | **red** — A1/A2 fail on all nodes with `missing-required-leg:...:mesh-id-key:mesh-peer-key` |
| `perm.pair-share`, aarch64 (probe) | `target/minimega/perm.pair-share/20261227T203215Z-aarch64-a1-86e5fe` | **red** — A1–A3 blocked (missing 9P client/mesh legs); node-identity legs fail on all five nodes |

Evidence layout notes:
- `control.native-cc` attempts contain `result.json`, `summary.md`, `runner.log`, `experiment.json`, `images.json`, `topology.mm`, `serial/cpu01.log`, `cc-responses/cpu01/*`, and `guest-results/cpu01/tmp/out.bin` (350000-byte payload copy). No writable disks or secrets are retained in evidence.
- Both control attempts record 350000-byte SHA-256 `0568a80c8f41...` for `cat` and `recv`, executable 0755 success, 0644 refusal, prompt cancellation (`cancel_elapsed` 0.85–1.30 s), and reconnect with same UUID and `reconnect-ok`.
- The `disc.relay-flood` and `perm.pair-share` directories are diagnostic probe evidence only; no M-GREEN claim is made.

## 5. Mandatory negative and adversarial checks

- **Native cc is not private NDJSON/MMCC:** live control evidence uses native `cc clients`/`cc exec`/`cc send`/`cc recv`/`cc process` over the pinned minimega server and r9-cc RON/gob; private protocol tests remain separate.
- **Malformed/truncated/unsupported-version native messages fail closed:** host RON/gob tests cover malformed, truncated, version, and out-of-order cases.
- **Unknown experiment/suite IDs, duplicates, empty suites, missing files, and app-name collisions fail evaluation:** registry/schema/CLI/mm tests pass.
- **Missing target architecture, native `cc`, Venus, nested r9SL, packet capture, or another required capability fails by name:** `mm-doctor --arch x86_64` reports `venue_missing:x86_64-native`; `control.native-cc` x86_64 result is `blocked` with that reason; nested-r9SL/PCAP capability checks are unit-tested, not live-claimed.
- **M8-C7 cannot pass by skipping absent `/dev/vm/clone`; C2 requires Eve and Alice; C4/C6 drivers; C3 paused rollback; both cpu03/venti01 PCAPs:** not executed; M4 not started.
- **Discovery alternate recovery uses a real secondary route; unregistered federation/dual mounts; permission masks:** fixture/unit oracles pass (`pair_lm=0x0040`, `pair_ab=0x0004`, old symmetric variant absent); live permission/discovery probes fail closed by named missing guest legs.
- **Required background jobs are killed/reaped and results retrieved; timeout/disconnect paths preserve evidence:** `control.native-cc` passes background kill, timeout, `rc -c sleep` cancellation with `sleeper_gone=True`, and disconnect/reconnect; host cancel logic is non-recursive and bounded.
- **No global clear or foreign cleanup:** lifecycle tests and live results record `globalClearUsed=false`, isolated `mm-...` namespaces, and owned cleanup only.
- **No suite prints GREEN for empty, skipped, unsupported, or partially failed selections:** runner/mm tests pass; the `control.native-cc` 2x run refused to claim GREEN until both fresh attempts were green; x86 and vertical probes are blocked/red.
- **Functional verdicts do not depend on unapproved benchmarks:** benchmarks are empty/not-run for control and vertical probes.
- **Registry definitions are canonical:** all edits to experiment definitions/drivers go through the pre-registered IDs; registry unchanged by diagnostic vertical probe runs.

## 6. Standard host checks

Run during implementation and at final integration (recorded at tested commit `df6263a6`):

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/r9-cc/Cargo.toml
python3 -m unittest discover -s gates/minimega/tests/cli -p 'test_*.py'
python3 -m unittest discover -s gates/minimega/tests/runner -p 'test_*.py'
python3 -m unittest discover -s gates/minimega/tests/venue -p 'test_*.py'
python3 -m unittest discover -s gates/minimega/experiments/permissions/pair-share/tests -p 'test_*.py'
python3 -m unittest discover -s gates/minimega/experiments/discovery/relay-flood/tests -p 'test_*.py'
python3 gates/minimega/tests/guest/test_guest_api.py
python3 gates/minimega/tests/registry/test_registry.py
python3 -m unittest discover -s gates/minimega/mm/tests -p 'test_*.py'
nix flake check --no-build
git diff --check
```

Results: `r9-cc` host tests passed; CLI (10), runner (33), venue (10), pair-share driver (11), relay-flood driver (10), guest API (192 checks), registry/schema (68 experiments, 22 suites, 14 retired rows, 4 schemas), and mm tests (13, 1 skipped) passed; `nix flake check --no-build` and `git diff --check` passed. Affected host checks were run on both sides of the M2.1 fix series (including after the final driver commit).

## 7. Phase ledger

| Phase | Integrated commits | Commands/evidence | Result and limitations |
|---|---|---|---|
| Planning | `5e2d25a5` | Approved package under `docs/minimega-experiments/` | Complete; no implementation or live evidence in that commit |
| M1 infrastructure | `70e28b9a`, `04a13cae`, `94d8ba47`, `78c31b1c`, `a0c5ca75`, `56315fe7`, `cb2ac0db`, `3b0ee58f`, `043cd5aa`, `0a18948c`, `c9cf3975`, `7a17b41f`, `c8013fe5`, `9224dcc5`, `3fe910b7`, `d84fbcec`, `1c1b4338`, `21f92bb3`, `e9c62b52`, `c142572a`, `12f408a2` | Host registry/schema/guest/fixture/runner/mm/Nix tests; aarch64 kernel/initrd/images built via `nix build git+file://$PWD#kernel-virt-minimega git+file://$PWD#initrd-fossil-a64 git+file://$PWD#minimega-image-aarch64-*` | Integrated; M2 live gates below. Build source filter excludes `gates`, `docs`, `.planning`, `.github`, `.claude`, `target`, `.git`, `flake.*` so runner/scenario/docs edits do not rebuild kernel/initrd; `sys/` edits do. `port/src` untouched by this work (no owner diff required). |
| M2.1 native cc control | Fix series: `6f46ebfb`/`4bf182a5`, `3e668020`/`77a02e78`, `484e6982`/`289be28e`, `475e5b69`/`00b3c870`, `a36b5bd3`, `c6e5a0b8`/`ba05b4c1`, `c9808aff`/`9c994488`, `9446f9fa`/`d1c4e664`, `1344dd6c`/`0be89a5e`, `c58532ec`, `77b91b72`/`df6263a6` | Fresh `control.native-cc` aarch64 2x at `df6263a6`: `20261227T201334Z-aarch64-a1-cf3fbc` and `20261227T201715Z-aarch64-a2-de866b` (C-GREEN 2/2). x86_64 preflight: `20261227T201332Z-x86_64-a1-c5f3fd` (blocked `venue_missing:x86_64-native`). | **aarch64 C-GREEN 2/2; x86 BLOCKED** by no x86_64-native venue on Darwin/aarch64 host. Fixes verified live: note-group cancellation of rc+grandchildren; native RON handshake retry with stale-session drain; port read timeout; stop/join of reader threads; command deletion after response so minimega does not replay old commands on reconnect; non-recursive bounded cancel. |
| M2.2 permission vertical | Probe driver `c142572a`, rc quoting fix `77b91b72`/`df6263a6` | Diagnostic aarch64 run `perm.pair-share` at `df6263a6` with temporary registry override: `20261227T203215Z-aarch64-a1-86e5fe` | **RED/BLOCKED** — fixture/plan and guest API pass; A1–A3 blocked by `missing-required-leg:9p-client:/bin/9pcon:/bin/auxtools`, `mesh-network:/net/ipifc`, `mesh-identity-enrollment:/mnt/factotum/ctl`; node-identity legs fail (node images do not apply configured `/dev/sysname` at boot); `R9_PAIR_SHARE_9P_ENDPOINT` unset. No PASS claim. |
| M2.3 discovery vertical | Probe driver `12f408a2` | Diagnostic aarch64 run `disc.relay-flood` at `df6263a6` with temporary registry override: `20261227T202059Z-aarch64-a1-bae1ba` | **RED/BLOCKED** — fixture/plan/topology pass; A1/A2 fail on cpu01..cpu04 with `missing-required-leg:...:mesh-id-key:mesh-peer-key`; production `discover` relay still lacks hop-limit byte-94 decrement and observable duplicate suppression at cpu03. No PASS claim. |
| M2.4 integrated 2x GREEN owner gate | — | Review of control evidence, vertical probes, artifacts, cleanup, failure injection, repeats | **NOT PASSED** — x86_64-native venue missing; both vertical slices blocked by named production/harness prerequisites; no owner authorization for M3–M6 |
| M2.2/M2.3 follow-up (partial) | `663294c3`, `e579476d`, `4adfc3e5`, merged `4094fac7`, `62d87731` | `cargo test --manifest-path sys/src/libstd_r9/examples/discover/Cargo.toml` (18 lib + 3 main tests pass): shim+body relay chain B->2/C->1/D->0, zero-hop drop, duplicate/Replay ordering, malformed shim; launcher peerSign validation; node preActivation sysname writes | **PARTIAL / NOT GREEN** — production code changes landed and host-tested; pair-share AEAD client/server, per-run credentials, network/route provisioning, probe rewrites, image rebuilds, and fresh 2x live runs were not completed; no missing-required-leg/probe-unimplemented result was removed yet and no M2 claim is made. |
| M3 core scenarios | — | — | Not started (blocked by M2.4) |
| M4 advanced scenarios | — | — | Not started (blocked by M2.4) |
| M5 full matrix | — | — | Not started |
| M6 closeout | — | — | Not started; documentation/evidence hygiene updated for executed scope |

## 8. Completion checklist

Do not declare completion until all applicable items are true:

- [ ] Native `cc` smoke is C-GREEN twice on both architectures. *(aarch64 2/2 GREEN; x86_64 `venue_missing:x86_64-native`)*
- [ ] Every accepted experiment is defined once under `gates/minimega/experiments/`. *(registry contracts pass; scenario drivers beyond M2 probes not implemented)*
- [x] Every individual and suite app evaluates and selects a nonempty supported set. *(host/Nix tests)*
- [ ] Every supported functional experiment is M-GREEN twice on each native target, or has an explicit owner-approved production blocker with no pass claim. *(M2.2/M2.3 probes red/blocked without owner approval; M3–M6 not run)*
- [x] Every required leg executed for the attempted gates; no silent skip or umbrella-only marker is accepted.
- [ ] Every suite returns nonzero when any member fails and retains per-member evidence. *(host behavior tested; live suites not started)*
- [ ] Benchmark results are reported separately with original targets and venue identity. *(no live benchmarks claimed)*
- [ ] Scattered example orchestrators are replaced by links to canonical experiment IDs. *(not part of executed M1/M2 scope)*
- [x] Affected host checks and final integrated acceptance runs pass twice. *(host tests pass; aarch64 control 2/2 green; x86/vertical blockers recorded)*
- [x] Documentation matches implementation and evidence; unrelated workstreams are untouched.
- [x] Completed artifacts pruned; no push occurs without owner approval. *(worktrees retained clean: main, integration, cc, scenarios)*
