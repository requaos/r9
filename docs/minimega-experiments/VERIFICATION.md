# Unified Minimega Experiments — Verification Ledger

**Current status:** planning package only; no implementation and no r9 scenario has run on minimega
**Scenario count:** 67 accepted source experiments plus `control.native-cc`
**Next gate:** M1 infrastructure, followed by native `cc` and two vertical slices on both architectures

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
| **G1 registry/contracts** | All 67 IDs plus control registered once; explicit nonempty suites; retired entries have no apps; schema and collision tests pass | Pending |
| **G2 native protocol** | RON/gob golden vectors and malformed/version tests; native command/file/response unit tests | Pending |
| **G3 topology/images** | Rendered aarch64/x86_64 `.mm`; unique disks; native backchannel; reproducible role images; namespace cleanup; no global clear | Pending |
| **G4 Nix surface** | Every individual/2x/suite/plan app evaluates lazily; router/list/doctor works; no missing or empty selection | Pending |
| **G5 native cc smoke** | `control.native-cc` C evidence twice on both native targets, including binary/large transfer, exec/background/kill/reconnect | Pending |
| **G6 permission vertical** | `perm.pair-share` M evidence twice on both targets through native `vm cc` | Pending |
| **G7 discovery vertical** | `disc.relay-flood` M evidence twice on both targets using the four-node topology | Pending |
| **G8 core suites** | Permissions, discovery, cpusrv, domctl-rbac, and roadssrv functional matrix | Pending |
| **G9 migration** | M8-C1…C8 with all required legs, both C2 halves, actual C3 rollback, C4/C6 drivers, mandatory C7, and both PCAP checks | Pending |
| **G10 advanced suites** | GPUI, fleet, VM, inference, and telemetry functional evidence or named owner-approved production blockers without pass claims | Pending |
| **G11 repeat/matrix** | Every supported functional experiment GREEN twice on each native target; every suite aggregates all failures | Pending |
| **G12 benchmarks** | Original timing/FPS/throughput targets and measured p50/p95/p99 reported separately with venue identity | Pending |
| **G13 documentation/hygiene** | Scattered drivers replaced by registry links; actual docs/evidence; no unrelated changes; worktrees/artifacts pruned | Pending |

## 3. Planned command surface

These commands are the interface to implement; they do not exist yet.

```sh
nix run .#mm-list
nix run .#mm-doctor -- --arch aarch64
nix run .#mm-doctor -- --arch x86_64

nix run .#mm-control-native-cc-2x -- --arch aarch64
nix run .#mm-control-native-cc-2x -- --arch x86_64
nix run .#mm-perm-pair-share-2x -- --arch aarch64
nix run .#mm-perm-pair-share-2x -- --arch x86_64
nix run .#mm-disc-relay-flood-2x -- --arch aarch64
nix run .#mm-disc-relay-flood-2x -- --arch x86_64

nix run .#mm-suite-permissions-2x -- --arch aarch64
nix run .#mm-suite-discovery-2x -- --arch x86_64
nix run .#mm-suite-migration-2x -- --arch aarch64
```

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

## 5. Mandatory negative and adversarial checks

At minimum prove:

- Private NDJSON/MMCC is not mistaken for native minimega RON/gob compatibility.
- Malformed, truncated, unsupported-version, and out-of-order native protocol messages fail closed.
- Unknown experiment/suite IDs, duplicates, empty suites, missing files, and app-name collisions fail evaluation.
- Missing target architecture, native `cc`, Venus, nested r9SL, packet capture, or another required capability fails by name.
- M8-C7 cannot pass by skipping absent `/dev/vm/clone`; C2 requires Eve and Alice; C4 and C6 have real drivers; C3 performs the actual paused rollback.
- Both cpu03 and venti01 PCAPs are verified for M8-C1.
- Discovery alternate recovery uses a real secondary route, not only restoration of the original link.
- Unregistered federation uses an identity absent from the registry; dual mounts have working routes.
- `pair_lm` is `0x0040`, `pair_ab` remains `0x0004`, and the old symmetric team-write variant is absent.
- Required background jobs are killed/reaped and their results retrieved; timeout and disconnect paths preserve evidence.
- No setup/teardown command clears global minimega state or another run's namespace/disks.
- No suite prints GREEN for empty, skipped, unsupported, or partially failed selections.
- Functional verdicts do not depend on unapproved timing/FPS/throughput thresholds.
- No experiment definition is silently edited in a subsystem document without updating the canonical registry.

## 6. Standard host checks

Run affected checks during implementation and the complete affected set twice after integration:

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/r9-cc/Cargo.toml
cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test-9p
cargo xtask test-user
nix flake check --no-build
git diff --check
```

Add the new registry/runner/backend test commands when their crates and apps exist. Live minimega apps are not ordinary sandboxed Nix checks.

## 7. Phase ledger

| Phase | Integrated commits | Commands/evidence | Result and limitations |
|---|---|---|---|
| Planning | This planning-package commit | Scenario/source review and owner decisions recorded in this package | Complete; no implementation or live evidence |
| M1 infrastructure | Pending | Pending | Pending |
| M2 vertical slices | Pending | Pending | Pending |
| M3 core scenarios | Pending | Pending | Pending |
| M4 advanced scenarios | Pending | Pending | Pending |
| M5 full matrix | Pending | Pending | Pending |
| M6 closeout | Pending | Pending | Pending |

## 8. Completion checklist

Do not declare completion until all applicable items are true:

- [ ] Native `cc` smoke is C-GREEN twice on both architectures.
- [ ] Every accepted experiment is defined once under `gates/minimega/experiments/`.
- [ ] Every individual and suite app evaluates and selects a nonempty supported set.
- [ ] Every supported functional experiment is M-GREEN twice on each native target, or has an explicit owner-approved production blocker with no pass claim.
- [ ] Every required leg executed; no silent skip or umbrella-only marker is accepted.
- [ ] Every suite returns nonzero when any member fails and retains per-member evidence.
- [ ] Benchmark results are reported separately with original targets and venue identity.
- [ ] Scattered example orchestrators are replaced by links to canonical experiment IDs.
- [ ] Affected host checks and final integrated acceptance runs pass twice.
- [ ] Documentation matches implementation and evidence; unrelated workstreams are untouched.
- [ ] Completed workers and bulky superseded artifacts are pruned safely; no push occurs without owner approval.
