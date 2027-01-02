# Testing and CI

> **Status:** Current implementation and recorded verification boundaries; focused host counts below are recorded from the 2026-12-28 canonical full-parity pass; follow-up `06-17`..`06-24` host/model and venue results are in `06-24-EVIDENCE.md`.
> **Verified against:** 2026-12-28 canonical full-parity source plus the 2026-12-31 / 2027-01-01 follow-up implementation and evidence records.
> **Scope:** Evidence classes, QEMU venues, host suites, documentation checks, current workflows, canonical live-gate boundaries, and the contract for adding gates. Counts apply to the recorded pass and source state, not an unrelated checkout or venue.

r9 separates implementation from evidence. A test file, Nix app, checked requirement box, or green historical log does not by itself prove current behavior on every venue. Record the exact source revision, command, architecture, accelerator or board, capture, and pass marker for each claim.

## Evidence classes

| Class | What it can establish | Current entry points and boundaries |
|---|---|---|
| **Host evidence** | Unit, integration, golden, codec, mock, packet, in-memory, and host-oracle behavior. Fast feedback for pure cores and negative cases. | `cargo xtask check`, `clippy`, `test`, `test-9p`, `test-user`, `ureg-check`, `rfork-header --check`, `nix flake check`, and the focused export/rexec host suites and loopback gate below. Host success does not prove boot, driver, or board behavior. |
| **QEMU evidence** | A named booted-guest scenario on a stated architecture and accelerator, with required serial/capture assertions. | `cargo xtask boot-test`, `nix run .#boot-r9-*`, `cargo xtask gate --full`, and the self-hosting scripts. Standalone QEMU is not minimega evidence. |
| **Physical evidence** | Behavior on a named physical board, device, firmware/backend, and run. | Raspberry Pi 4B and Orange Pi RV2 have bare-metal paths. A kernel build or QEMU boot is not a physical run; cite the actual board/run artifacts. |
| **Minimega evidence** | Native minimega orchestration and native `cc` results on a rendered cluster. | **Planning only** in this checkout. No `gates/minimega/` implementation or `mm-*` apps exist, so no current minimega pass may be claimed. |
| **Performance evidence** | A measured distribution tied to a host, resource budget, workload, and revision. | Keep benchmarks separate from functional pass/fail. A timing target in a design document is not a measurement or a functional oracle. |

The native aarch64 self-hosting results are a particularly strong form of QEMU evidence: r9 compiled its own kernel/userland and booted the result, and the bootstrap built the next-stage `rustc`. The symmetric x86_64 scripts provide ELF/parity checks, but some live q35 legs remain venue-pending. See [Self-hosting](self-hosting.md) for the exact matrix and the scope of the reproducibility assertion.

## Host suites

Run the principal checks through the pinned development shell:

```sh
nix develop -c cargo xtask check --verbose
nix develop -c cargo xtask clippy --verbose
nix develop -c cargo xtask clippy --arch aarch64 --config virtshell --verbose
nix develop -c cargo xtask clippy --arch x86-64 --config q35cpu --verbose
nix develop -c cargo xtask test --verbose

# Focused suites and generated-contract checks
nix develop -c cargo xtask test-9p
nix develop -c cargo xtask test-user
nix develop -c cargo xtask ureg-check
nix develop -c cargo xtask rfork-header --check

# Follow-up integrated multi-node host/model targets and gate selftests
nix develop -c cargo test -p port --test domstate_integration
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml --test multinode
python3 gates/mesh/domstate-multinode.py --selftest
python3 gates/mesh/domstate-multinode.py --check-docs

# Separate, slower Miri run; not part of `cargo xtask test`
nix develop -c cargo xtask miri --seeds 64
```

`cargo xtask test` selects architecture-crate host tests by host architecture. CI therefore has both an x86_64 Linux test job and an `ubuntu-24.04-arm` job. Do not treat an x86_64-only local run as coverage of the aarch64 host-test leg.

`test-9p` refuses a missing listed test file. `test-user` refuses a missing pure core, a core that ran no tests, or an unexpectedly slow core. Miri refuses an empty TPHT test set. These are useful models for new suites: an empty selection is a failure, not success.

The devshell supplies the pinned toolchain and QEMU. A different local rustup setup can change which host-compatible legs are available, so use the CI commands when claiming CI-equivalent host evidence.

### Canonical mesh, identity, revocation, and RBAC suites

These focused suites exercise the canonical unversioned formats and negative rejection cases. Run them from the repository root inside the pinned development shell; they are host evidence only, and this page does not claim they were rerun for the documentation update.

```sh
nix develop -c cargo test -p ds --test idset64
nix develop -c cargo test -p crypto --test identity
nix develop -c cargo test -p crypto --test identity_directory
nix develop -c cargo test -p crypto --test identity_envelopes
nix develop -c cargo test -p crypto --test idset64_vectors
nix develop -c cargo test -p crypto --test noise_ik

nix develop -c cargo test --manifest-path sys/src/lib/r9-issuer/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/lib/r9-identity-store/Cargo.toml --all-features
nix develop -c cargo test --manifest-path sys/src/lib/r9-identity-transport/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml

nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/beacon/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/discover/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/meshsession/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/enroll/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/enrollsrv/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/meshsetup/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/crlsync/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/migd/Cargo.toml

nix develop -c cargo test --manifest-path tools/r9term/Cargo.toml --workspace
nix develop -c cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
nix develop -c cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
nix develop -c cargo test --manifest-path tools/perm-suites/Cargo.toml

nix develop -c cargo test -p fossil --test rbac
nix develop -c cargo test -p port --test exportfs_rbac_reclaim
nix develop -c cargo test -p port --test proc_snap_wire_v2_test --test proc_mig_test
```

### Canonical export/rexec full-parity suites

These focused targets are host evidence only. `certified_export_parity` is listed in `xtask/src/test9p.rs` under `PORT_TESTS`; `exportfs_multi_client` is a separate port integration target exercised by the focused command and by the canonical loopback gate (as of this check it is not in the `test-9p` list). `meshsession`'s `segmented::stream_tests` cover the generic rexec raw handoff and maximum 33/17/1/50 fragments; `cpusrv` admission tests cover `Service::Rexec`, aname `rexec`, required `cpu_access`, mapped identity, the authenticated byte-session handoff, guards, and maximum fragments; `nettools` lib tests cover `remote::listen` supervision (32-child cap, reaping/backpressure, watchdog, fd-2 sink) and `remote::exec` strict CLI/records, with `tests/rexec_parity.rs` covering real protected profiles, mapped identity, I/O, process isolation, concurrency, and live revocation. The `nixcfg`/`nixcfg-parity`, `meshsetup`, `r9-rebuild` generation, and `inst` lib checks cover the deployment, provisioning, packaging, and installer schema side.

```sh
nix develop -c cargo test -p port --lib
nix develop -c cargo test -p port --test certified_export_parity
nix develop -c cargo test -p port --test exportfs_multi_client
nix develop -c cargo test -p port --test exportfs_rbac_reclaim \
  --test quota_enforcer --test aead_exportfs --test aead_lease --test reclaim_batch_test

nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/meshsession/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/nettools/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
nix develop -c cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/meshsetup/Cargo.toml
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml --test generation
nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml --lib
```

Recorded host results for the 2026-12-28 canonical full-parity pass (all commands exited 0; no failed tests):

| Check | Recorded result |
|---|---|
| `port --lib` | 723 passed, 2 ignored |
| `certified_export_parity` | 28 passed |
| `exportfs_multi_client` | 28 passed |
| Focused port suites | 58 passed: `exportfs_rbac_reclaim` 26, `aead_exportfs` 6, `aead_lease` 11, `quota_enforcer` 7, `reclaim_batch_test` 8 |
| `meshsession` | 36 passed (including `segmented::stream_tests`) |
| `cpusrv` | 51 passed (1 ignored) lib tests plus 5 `role_inversion` tests |
| `nettools` | 227 passed: 164 lib, 1 binary, 8 `ipwire`, 15 `lifecycle`, 3 `ndb_dns`, 26 `rexec_parity`, 6 `rexec_security`, 4 `streams` |
| `r9-nixcfg` | 175 lib passed plus 86 integration passed (32 desktop, 13 hardware, 7 options, 20 pkgs, 3 rbac, 1 roundtrip, 10 security_mesh) |
| `tools/nixcfg-parity` | 28 passed: 1 lib, 9 desktop_content, 6 options, 2 packaging, 7 parity, 3 rbac |
| `meshsetup` | 16 passed: 6 lib, 1 cli, 9 provisioning |
| `r9-rebuild --test generation` | 22 passed |
| `inst --lib` | 10 passed |

These are host results only. The canonical export/rexec loopback gate drives the selected subsets of these suites with fresh canonical fixtures; its 2026-12-28 run passed every selected suite and ended with `ALL STAGES PASS` (port `mesh::certified` 19, `certified_export_parity` 28, `exportfs_multi_client` 28, meshsession stream 9, nettools listen 15 and exec 8, `rexec_parity` 26, cpusrv admission 25). The two-guest QEMU gate is created but unrun. Minimega and physical venues remain unrun.

Cross-target builds for the canonical binaries use the same command shape as the workspace build:

```sh
for arch in aarch64 x86-64; do
  for program in beacon discover domctl enroll enrollsrv factotum meshsetup cpusrv exportfs crlsync migd migctl is4live; do
    cargo xtask std --arch "$arch" --program "$program"
  done
done
```

`is4live` is a disposable test fixture, not a program enabled in ordinary images.

## Documentation validation

Documentation checks are host-only and run without QEMU. The publish-wiki workflow validates links, terminology, and Mermaid before mirroring to the GitHub Wiki on `main`; the `docs` workflow runs link and Mermaid checks for documentation changes.

```sh
python3 tools/check-docs-links.py
python3 tools/check-docs-terminology.py
python3 tools/check-docs-terminology.py --self-test
python3 tools/tests/test_check_docs_terminology.py
python3 tools/check-mermaid.py

python3 tools/publish-wiki.py \
  --destination <temporary-wiki-directory> \
  --repository <owner>/<repo> \
  --sha "$(git rev-parse HEAD)"
```

The terminology checker scans canonical pages for retired wire/API identifiers and high-confidence planning shorthand, with explicit allowances for names such as Plan 9, `Noise_IKpsk2`, algorithm phases, Mermaid `stateDiagram-v2`, and Argon2 `V0x13`. It accepts explicit file paths to check a subset. The GitHub Wiki mirror is read-only; edit `docs/` and let the workflow render it.

## QEMU venues: TCG, KVM, and HVF

| Venue | Where it runs | Evidence and operational notes |
|---|---|---|
| **TCG** | All supported development hosts, including cross-architecture guests. | The common `r9-vm` default and the explicit hosted-CI choice. Portable, but slower and with different timing/interrupt behavior from hardware acceleration. Use `qemu64` for x86_64 and `cortex-a72` for aarch64 unless a gate deliberately selects another model. |
| **KVM** | Native x86_64 Linux with usable `/dev/kvm`; suitable standalone aarch64 scripts can also select KVM on a matching Linux host. | The x86_64 reference venue, using the host CPU model. KVM is acceleration inside QEMU, **not physical evidence**. The common `r9-vm` accelerator check explicitly permits KVM on `x86_64-linux`. |
| **HVF** | Native aarch64 macOS. | The aarch64 Darwin reference venue and the recorded native self-hosting venue. The common launcher permits HVF on `aarch64-darwin` and selects the host CPU model. |

Examples:

```sh
# Portable hosted-CI shape
R9_ACCEL=tcg nix run .#boot-r9-smoke
R9_ACCEL=tcg nix run .#boot-r9-smoke-x64

# Native accelerated venues
R9_ACCEL=hvf nix run .#boot-r9-smoke
R9_ACCEL=kvm nix run .#boot-r9-smoke-x64

# Direct xtask boot tests: flag beats R9_ACCEL, which beats TOML
cargo xtask boot-test --arch x86-64 --config q35 --accel tcg --cpu qemu64 --verbose
cargo xtask boot-test --arch aarch64 --config virt --accel hvf --verbose

# Inspect rather than execute a launch plan
nix run .#r9-vm -- --print gates/nix/smoke-a64.nix
```

Always record the accelerator that actually ran. The common launcher rejects an invalid accelerator/host pair instead of silently downgrading it. The manual `x64-venue` workflow can fall back to TCG when KVM is unavailable, but it prints a warning; a requested-KVM run that fell back is TCG evidence only.

Run gates serially when they share `target/images`, fixed host-forwarded ports, or heavy TCG CPU budgets. Keep captures under the gate's `R9_GATE_OUT`; a timeout, panic, missing marker, or absent capture is not a pass.

## Canonical mesh, RBAC, export/rexec, and migration live gates

These opt-in gates require their stated venue. They are not substituted for host suites, and a green host test is not a live pass.

- QEMU mesh gates: `nix run .#boot-r9-mesh-discovery-a64`, `nix run .#boot-r9-mesh-discovery-x64`, `nix run .#boot-r9-mesh-telemetry-a64`, `nix run .#boot-r9-mesh-telemetry-x64`, `nix run .#boot-r9-mesh-two-vm-a64`, and `nix run .#boot-r9-mesh-two-vm-x64`. Run discovery gates twice serially when claiming lifecycle or revocation stability.
- x86_64 CPU session gate: `nix run .#boot-r9-cpu-session-x64`.
- Certified-session ARM64 guest gate: `R9_ACCEL=hvf R9_IS4_TCP=1 R9_IS4_DEPLOY=1 R9_IS4_NATIVE=1 R9_IS5_SESSIONS=1 R9_IS5_MIGRATE=1 R9_IS5_VIEW=1 bash gates/mesh/is4-live-a64.sh` (use `R9_ACCEL=tcg` on Linux), and the loopback client gate `bash gates/mesh/is4-clients.sh`.
- **Canonical export/rexec host loopback gate:** `bash gates/mesh/canonical-export-rexec-clients.sh`. This is host evidence, not QEMU: it generates fresh canonical fixture material through `gates/mesh/canonical-export-rexec-fixtures.sh` (authority pin/witness, protected server/client/parent/import-only profiles, private keyblobs, signed directory/policy timeline, and witnessed publication/revocation receipts), then runs the `port` `mesh::certified` tests, `certified_export_parity`, `exportfs_multi_client`, `meshsession` stream handoff tests, `nettools` listen/exec and `rexec_parity`, and `cpusrv` admission tests. Missing targets or named cases print `PENDING` and exit non-zero; there is no skip-as-pass. In the recorded 2026-12-28 run the fixture step and every selected suite passed (port `mesh::certified` 19, `certified_export_parity` 28, `exportfs_multi_client` 28, meshsession stream 9, nettools listen 15, nettools exec 8, `rexec_parity` 26, cpusrv admission 25), and the gate ended with `ALL STAGES PASS`. The script still treats missing targets or named cases as `PENDING` named failures that exit non-zero; there is no skip-as-pass. Fixture secrets are generated at run time into a private directory and are never printed or placed in Nix, argv, logs, or docs.
- **Canonical export/rexec two-guest QEMU gate:** `nix run .#boot-r9-canonical-export-rexec-x64` (x86_64 q35 stream L2; `R9_ACCEL=kvm` default or `tcg`), each guest the cpu manifest's tree on its own Fossil root through the launch base. Guest A serves a writable `root=/ mode=rw` export on 17011 (the tree under test is `/tmp/export-root` inside it) and runs `listen1` with per-call `rexexec` on 17009; guest B drives `#m/ctl mount` writes/create/rename/remove, nested bind/ramfs/union isolation, two clients and detached rebind, successor demotion and quota, `rx`/`rexexec` stdio/exit/concurrency, unauthorized no-spawn, leaf/parent/UID revocation, and legacy-argument rejection, asserting the named `ce-b: *-OK` markers. **Registered in `flake.nix`; its ISO form overran the kernel's module stash and never ran. Moved to Fossil roots and run on the x86_64 KVM host on 2026-12-30, where it passes — `CANONICAL-EXPORT-REXEC-PASS`, twice — after four kernel fixes the run uncovered (the export's replay of a bind inside a posted service, a 9P clone that never reached the exporter's backend, a client's sync refused for a backend without fenced writes, a removed fid that kept its handle) and the fixture's own first run-through (`docs/r9-x64-gate-venues.md`, "The canonical export/rexec two-guest gate on Fossil roots"). The gate is in no CI workflow, and its TCG leg was not run there.** The fixture is generated per run and staged into the guests' root image through the venue's `extraFiles`, which copies the per-run private keyblobs into the Nix store for the image build (the aarch64 Fossil-export gate's method); none is printed, passed on argv, or written to a log.
- General-purpose two-guest migration: `gates/mig/mig-two-vm-a64.sh`; the symmetric x86_64 script requires an `x86_64-linux` venue. The separate `06-25` certified LIVE_SWAP venue is `nix run .#boot-r9-certified-live-swap-a64` / `-x64` (`gates/mig/certified-live-swap.expect`, `nix/gates/certified-live-swap-{a64,x64}.sh`): three durable-disk domstate replicas plus source and destination serving nodes (five guests over vde L2), fresh signed domstate/mesh/protected-profile fixtures staged privately, userland `migd --certified-export` carrying real `ExportSession` state, production `migd --migrate --config` and `migd --serve --certified-config`, `migwork certified` workload/fault modes, and named markers for valid continuity, refusal matrix, rollback-injected thaw, retry/abort-after-commit, domstate retry, and old-source refusal. `mig_orchestrator.py --selftest-certified` checks ten named gate mutations. `migd --migrate` exposes only the authenticated certified path; the pre-certified engine remains host-test-only. Fresh aarch64 HVF runs pass twice; native x86_64 Linux KVM remains required and unavailable on the current aarch64-darwin host (`06-25-SUMMARY.md`). On the native x86_64 Linux `/dev/kvm` host, `bash gates/mig/certified-live-swap-x64-run.sh` runs the two fresh `R9_ACCEL=kvm` captures at `/tmp/r9-cls-x1`/`x2` with `SHA256SUMS`; this branch also uses a host-side election wait and explicit chain-image binary preflight.
- Follow-up durability, domstate, quota, multipath, and integrated gates: `nix run .#boot-r9-durability-powerfail-a64` / `-x64` (forced QEMU power cut; not physical media), `nix run .#boot-r9-domstate-a64` / `-x64` (four-guest consensus/client), `nix run .#boot-r9-domstate-quota-a64` / `-x64` (six-guest two-serving-node quota), `nix run .#boot-r9-mesh-multipath-a64` / `-x64` (certified BulkPage multipath), and `nix run .#boot-r9-domstate-multinode-a64` / `-x64` (integrated entrypoint `gates/mesh/domstate-multinode.py`, which validates the evidence ledger and selftests/docs assertions). The integrated live driver is not available; `--live` records a visible `SKIPPED` and exits non-zero, never a pass. `06-24-EVIDENCE.md` records each fresh run or explicit skip; do not infer a venue from an older commit or from host/model suites.

**Venue status:** the host loopback client gate `bash gates/mesh/is4-clients.sh` passed on 2026-12-28. The focused host suites listed above were recorded for the canonical full-parity pass (counts in the table above). The canonical export/rexec host loopback gate passed fresh fixtures, all selected suites, and its final `ALL STAGES PASS` marker on 2026-12-28. For the 2026-12-31/2027-01-01 follow-up, host/model suites and the recorded QEMU aarch64/x86_64 gates (durability, four-guest domstate, six-guest quota, multipath, stream) passed as recorded in `06-24-EVIDENCE.md` and the plan summaries. For `06-25`, the fresh aarch64 HVF five-guest certified LIVE_SWAP venue passed twice and host/build/docs checks are recorded in `06-25-SUMMARY.md`; native x86_64 Linux KVM is unavailable on this aarch64-darwin host (no `/dev/kvm`) and remains an explicit open venue, so `DIST-20` stays open. The integrated three-replica/two-serving-node live driver, native minimega, and physical hardware remain skipped/unclaimed. Venues not executed on the current commit are listed as skipped or pending rather than inferred from older runs: QEMU aarch64 and x86_64 discovery, telemetry, two-VM, and canonical export/rexec two-guest gates; the x86_64 CPU-session gate; the ARM64 certified-session guest gate; both general-purpose two-guest migration gates; native minimega cluster runs (no implementation or CI lane in this checkout); physical Raspberry Pi, Orange Pi, desktop, and Android hardware; and CI host legs not executed on the current commit.

## Current CI workflows

Workflow definitions show what CI is configured to run, not that the newest run passed. Use the run log and artifacts for current evidence.

| Workflow | Trigger | Current coverage and boundaries |
|---|---|---|
| [`xtask.yml`](../../.github/workflows/xtask.yml) | Push or pull request to `main` | Default and architecture-specific check/clippy legs; host tests on x86_64 and aarch64; x86_64, aarch64 (`default`, `virtshell`, `virtchurn`, `virtcpu`), and riscv64 builds; pure `boot-iso` build; three q35 boot profiles under explicit TCG. |
| [`gates.yml`](../../.github/workflows/gates.yml) | Every push and manual dispatch | Standalone QEMU gates on both architectures: debug/release smoke, one- and two-CPU forms, std/suites, networking, mesh, storage, memory pressure, Fossil roots, and launch-base switching; plus the deterministic `host-domstate-integration` host/model job (`domstate_integration`, `multinode`, gate selftests and docs assertions). Live architecture gates remain explicit venue/manual jobs and are not reported as CI passes when unexecuted. Hosted jobs use explicit TCG and do not mask failures with `continue-on-error`. |
| [`x64-venue.yml`](../../.github/workflows/x64-venue.yml) | Manual dispatch or a `ci/x64-venue*` branch | Native amd64 Linux triage for `smoke-smp1`, `net-smoke`, `auth`, and `tier1` at selected refs and accelerators. Enables/probes KVM when possible, records actual accelerators, uploads logs, and classifies venue versus code signatures. It is not the full self-hosting gate. |
| [`release.yml`](../../.github/workflows/release.yml) | Every pushed tag | Builds and boot-smokes x86_64/aarch64 ISOs, packages desktop and Android clients, and publishes only when all five assets exist. Release publication is not a replacement for development gates. |
| [`docs.yml`](../../.github/workflows/docs.yml) | Push or pull request touching `docs/` or doc-check tools, and manual dispatch | Runs link and Mermaid validation on GitHub runners. |
| [`publish-wiki.yml`](../../.github/workflows/publish-wiki.yml) | Push to `main` touching `docs/` or wiki tooling, and manual dispatch | Runs link, terminology, and Mermaid validation, renders the wiki, and pushes only when the rendered content changed. Requires an initialized GitHub Wiki and a write-capable `GITHUB_TOKEN`. |

Actions are pinned by full commit SHA, and the gate jobs do not receive secrets. The self-hosting scripts under `gates/selfhost/` are **not** per-push jobs in these workflows. Their evidence comes from recorded live runs in the requirements ledger, not from assuming that every commit continuously rebuilds `rustc` in CI.

The unified minimega harness has no CI lane because its implementation is still planning only. Do not infer minimega coverage from the many standalone QEMU jobs in `gates.yml`.

## Adding a gate

A new gate should make its oracle and evidence class obvious before it makes the tree green.

1. **Name the behavior and negative control.** State what must happen, which mutation or known-bad input must fail, and whether the result is host, QEMU aarch64, QEMU x86_64, minimega, physical, or benchmark evidence.
2. **Put the check at the cheapest honest layer.** Use a host unit/integration/golden test for pure logic. Use a boot gate only when the behavior requires a running kernel, guest program, device model, persistence, or multi-guest transport.
3. **Reuse the existing supply.** For QEMU, prefer a node/venue configuration under `gates/nix/`, `r9Image`, `r9-vm`, the shared prelude, and a series tail. Do not create a second image builder or duplicate the ISO/DTB composition logic.
4. **Expose the app deliberately.** Add the flake app only on hosts that can supply its runtime inputs and boot channel. Missing kernels, initrds, builders, drivers, or fixtures must fail evaluation/setup, not disappear behind an attribute-existence conditional.
5. **Register tier membership explicitly.** If it belongs to the full tier, update `FULL_APPS_*` and the matching output-directory map in [`xtask/src/gate.rs`](../../xtask/src/gate.rs), plus the witness-map tests. Keep unrelated tap/manual/scale gates out of the default tier and document why.
6. **Make CI fail visibly.** Add the appropriate workflow job with a bounded timeout, explicit `R9_ACCEL=tcg` on hosted runners, and no `continue-on-error`. Keep actions SHA-pinned and do not add secrets to ordinary gates.
7. **Require positive evidence.** Assert every expected stage and the final pass marker; reject panic/failure markers, early QEMU exit, timeout, missing/empty capture, zero selected tests, and missing artifacts. Preserve logs on both success and failure.
8. **Run the required repetition.** Use two fresh consecutive GREEN attempts where the gate's contract calls for them, then record revision, venue, command, captures, and remaining venues in the relevant ledger and topic page. The integrated follow-up gate (`gates/mesh/domstate-multinode.py`) additionally carries named deliberate-mutation selftests (`--selftest`) that must all fail with their named errors, frozen evidence row/top-level names, and documentation assertions (`--check-docs`); host/model rows are deterministic CI legs while architecture live drivers remain explicit venue jobs. New follow-up Rust modules stay under their crate/module `#![forbid(unsafe_code)]` boundaries as recorded in `UNSAFE-AUDIT.md`; no new unsafe claim is inferred from a host or QEMU gate.

### No silent skips

For a required gate, an unavailable capability is a **named failure**, not a skip: missing QEMU, `/dev/kvm` when KVM is mandatory, native `cc`, Venus, a target architecture, a fixture, a package blob, or a required disk must not produce GREEN. An explicitly optional experiment needs a different requirement ID or an owner-approved venue boundary; it must not silently vanish from a required suite. The canonical export/rexec loopback gate treats `PENDING` lines for missing targets or named cases as named failures under this rule; its 2026-12-28 run is a green gate-level pass with no `PENDING` lines.

There is one important existing compatibility pattern to interpret correctly. Several x86_64 self-hosting scripts validate native ELFs on any host, then—off `x86_64-linux`—print `GATE-VENUE not-linux` and exit 0 before the live q35 leg. That result means **host ELF checks passed; live evidence was not obtained**. It is not a live green. Automation requiring the live leg must run on `x86_64-linux` and require the actual pass marker, or fail when that venue is unavailable. Do not generalize this compatibility exit into a silent CI skip.

Likewise, `GATE-VENUE`, `T1-SKIP`, an ignored host test, an unsigned Android artifact, or a manual-only scale app must remain visible in reports. None may be counted as an executed passing leg.

## Physical and experiment follow-through

For a physical claim, retain the board model, storage/media, firmware and boot backend, serial adapter/settings, image hash, command or provisioning steps, console capture, and result. Raspberry Pi 4B SD-card workflows, x86_64 USB installer workflows, and Orange Pi RV2 bare-metal workflows are separate from QEMU CI and should not be reported as though hosted runners exercised them.

For future minimega work, follow the [harness contract](../minimega-experiments/README.md): native RON/gob `cc`, isolated namespaces, unique writable disks, registered experiment IDs, no empty suites, and no skipped required leg. Private r9-cc NDJSON/MMCC framing remains valid only for standalone QEMU harnesses; it is not native minimega evidence.

For the native compiler/bootstrap gates and their current aarch64/x86_64 evidence split, continue to [Self-hosting](self-hosting.md). For build supply and launch configuration, see [Development with Nix](nix.md).
