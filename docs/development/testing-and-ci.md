# Testing and CI

> **Status:** Current implementation and recorded verification boundaries; no new test run is claimed by this page.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** Evidence classes, QEMU venues, current workflows, and the contract for adding gates. Historical run counts and timings are intentionally not reproduced as current results.

r9 separates implementation from evidence. A test file, Nix app, checked requirement box, or green historical log does not by itself prove current behavior on every venue. Record the exact source revision, command, architecture, accelerator or board, capture, and pass marker for each claim.

## Evidence classes

| Class | What it can establish | Current entry points and boundaries |
|---|---|---|
| **Host evidence** | Unit, integration, golden, codec, mock, packet, in-memory, and host-oracle behavior. Fast feedback for pure cores and negative cases. | `cargo xtask check`, `clippy`, `test`, `test-9p`, `test-user`, `ureg-check`, `rfork-header --check`, and `nix flake check`. Host success does not prove boot, driver, or board behavior. |
| **QEMU evidence** | A named booted-guest scenario on a stated architecture and accelerator, with required serial/capture assertions. | `cargo xtask boot-test`, `nix run .#boot-r9-*`, `cargo xtask gate --full`, and the self-hosting scripts. Standalone QEMU is not minimega evidence. |
| **Physical evidence** | Behavior on a named physical board, device, firmware/backend, and run. | Raspberry Pi 4B and Orange Pi RV2 have bare-metal paths. A kernel build or QEMU boot is not a physical run; cite the actual board/run artifacts. |
| **Minimega evidence** | Native minimega orchestration and native `cc` results on a rendered cluster. | **Planning only** in this checkout. No `gates/minimega/` implementation or `mm-*` apps exist, so no current minimega pass may be claimed. |
| **Performance evidence** | A measured distribution tied to a host, resource budget, workload, and revision. | Keep benchmarks separate from functional pass/fail. A timing target in a design document is not a measurement or a functional oracle. |

The native aarch64 self-hosting results are a particularly strong form of QEMU evidence: r9 compiled its own kernel/userland and booted the result, and Stage-1 built Stage-2 `rustc`. The symmetric x86_64 scripts provide ELF/parity checks, but some live q35 legs remain venue-pending. See [Self-hosting](self-hosting.md) for the exact matrix and the scope of the reproducibility assertion.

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

# Separate, slower Miri run; not part of `cargo xtask test`
nix develop -c cargo xtask miri --seeds 64
```

`cargo xtask test` selects architecture-crate host tests by host architecture. CI therefore has both an x86_64 Linux test job and an `ubuntu-24.04-arm` job. Do not treat an x86_64-only local run as coverage of the aarch64 host-test leg.

`test-9p` refuses a missing listed test file. `test-user` refuses a missing pure core, a core that ran no tests, or an unexpectedly slow core. Miri refuses an empty TPHT test set. These are useful models for new suites: an empty selection is a failure, not success.

The devshell supplies the pinned toolchain and QEMU. A different local rustup setup can change which host-compatible legs are available, so use the CI commands when claiming CI-equivalent host evidence.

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

## Current CI workflows

Workflow definitions show what CI is configured to run, not that the newest run passed. Use the run log and artifacts for current evidence.

| Workflow | Trigger | Current coverage and boundaries |
|---|---|---|
| [`xtask.yml`](../../.github/workflows/xtask.yml) | Push or pull request to `main` | Default and architecture-specific check/clippy legs; host tests on x86_64 and aarch64; x86_64, aarch64 (`default`, `virtshell`, `virtchurn`, `virtcpu`), and riscv64 builds; pure `boot-iso` build; three q35 boot profiles under explicit TCG. |
| [`gates.yml`](../../.github/workflows/gates.yml) | Every push and manual dispatch | Standalone QEMU gates on both architectures: debug/release smoke, one- and two-CPU forms, std/suites, networking, mesh, storage, memory pressure, Fossil roots, and launch-base switching. Hosted jobs use explicit TCG and do not mask failures with `continue-on-error`. |
| [`x64-venue.yml`](../../.github/workflows/x64-venue.yml) | Manual dispatch or a `ci/x64-venue*` branch | Native amd64 Linux triage for `smoke-smp1`, `net-smoke`, `auth`, and `tier1` at selected refs and accelerators. Enables/probes KVM when possible, records actual accelerators, uploads logs, and classifies venue versus code signatures. It is not the Stage-P5 self-hosting gate. |
| [`release.yml`](../../.github/workflows/release.yml) | Every pushed tag | Builds and boot-smokes x86_64/aarch64 ISOs, packages desktop and Android clients, and publishes only when all five assets exist. Release publication is not a replacement for development gates. |

Actions are pinned by full commit SHA, and the gate jobs do not receive secrets. The self-hosting Stage-P5 scripts under `gates/selfhost/` are **not** per-push jobs in these workflows. Their evidence comes from the recorded live runs in the requirements ledger, not from assuming that every commit continuously rebuilds `rustc` in CI.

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
8. **Run the required repetition.** Use two fresh consecutive GREEN attempts where the gate's contract calls for them, then record revision, venue, command, captures, and remaining venues in the relevant ledger and topic page.

### No silent skips

For a required gate, an unavailable capability is a **named failure**, not a skip: missing QEMU, `/dev/kvm` when KVM is mandatory, native `cc`, Venus, a target architecture, a fixture, a package blob, or a required disk must not produce GREEN. An explicitly optional experiment needs a different requirement ID or an owner-approved venue boundary; it must not silently vanish from a required suite.

There is one important existing compatibility pattern to interpret correctly. Several x86_64 self-hosting scripts validate native ELFs on any host, then—off `x86_64-linux`—print `GATE-VENUE not-linux` and exit 0 before the live q35 leg. That result means **host ELF checks passed; live evidence was not obtained**. It is not a live green. Automation requiring the live leg must run on `x86_64-linux` and require the actual pass marker, or fail when that venue is unavailable. Do not generalize this compatibility exit into a silent CI skip.

Likewise, `GATE-VENUE`, `T1-SKIP`, an ignored host test, an unsigned Android artifact, or a manual-only scale app must remain visible in reports. None may be counted as an executed passing leg.

## Physical and experiment follow-through

For a physical claim, retain the board model, storage/media, firmware and boot backend, serial adapter/settings, image hash, command or provisioning steps, console capture, and result. Raspberry Pi 4B SD-card workflows, x86_64 USB installer workflows, and Orange Pi RV2 bare-metal workflows are separate from QEMU CI and should not be reported as though hosted runners exercised them.

For future minimega work, follow the [harness contract](../minimega-experiments/README.md): native RON/gob `cc`, isolated namespaces, unique writable disks, registered experiment IDs, no empty suites, and no skipped required leg. Private r9-cc NDJSON/MMCC framing remains valid only for standalone QEMU harnesses; it is not native minimega evidence.

For the native compiler/bootstrap gates and their current aarch64/x86_64 evidence split, continue to [Self-hosting](self-hosting.md). For build supply and launch configuration, see [Development with Nix](nix.md).
