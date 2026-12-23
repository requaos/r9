# r9

**Plan 9 from Bell Labs, reimagined in Rust.**

<p align="center">
  <img src="docs/img/plan-r.svg" alt="A TOP SECRET dispatch sheet bearing a large boxed letter R: Plan R authenticated, proceed with r9" width="520">
</p>

r9 combines an SMP kernel, a native Rust userland and an authenticated `9P2000.aead` network protocol. It keeps Plan 9's per-process namespaces, file-oriented devices and `rfork`. The [Rust standard library port](sys/src/libstd_r9/README.md) lets programs use `std` and run as static ELF64 binaries on r9.

> **Harvey is retired and archived read-only (Phase 16).** Harvey provided the original 64-bit reference and bootstrap userland. Builds now use this checkout. [The bootstrap inventory](sys/bootstrap/README.md) records the six Plan 9 compiler tools, headers, runtime archives and fixtures carried from the final pin, `c697666`.

## Releases

Each pushed tag runs the [release workflow](.github/workflows/release.yml). It boots both release ISOs in QEMU and publishes them alongside the Android APK, Apple silicon DMG, Linux x86-64 `.tgz` and `SHA256SUMS` on [GitHub Releases](https://github.com/requaos/r9/releases). See [release builds and signing](docs/releases.md) for the machine profiles and packaging details.

Run the native r9term client from this checkout on the matching host:

```sh
nix run .#r9term-aarch64-darwin
nix run .#r9term-x86_64-linux
```

## Quick start

From the checkout root, use Nix with flakes enabled. The [flake](flake.nix) defines development shells for `aarch64-darwin`, `aarch64-linux` and `x86_64-linux`, with the pinned Rust nightly, `rust-src`, LLVM tools, QEMU and device-tree tools.

```sh
nix develop
nix run .#boot-r9-smoke
```

The smoke test boots an ARM64 `virt` guest, runs commands in `rc`, creates and reaps 640 processes, then checks that `init` restarts the shell. Look for `smoke-r9: ALL STAGES PASS`. The default serial log is `target/gates/smoke-r9/smoke-r9.log`. To force software emulation, run `R9_ACCEL=tcg nix run .#boot-r9-smoke`.

Raspberry Pi 4B first-boot provisioning, factory-reset warnings, networking/remote packages and guided `meshsetup`/`r9term` enrollment are documented in the [first-boot installer guide](docs/installer/README.md).

For the declarative desktop on either architecture (`aarch64` or `x86_64-linux`), run:

```sh
nix run .#boot-r9-desktop
```

`boot-r9-desktop` aliases the `r9-vm` launcher (`nix run .#r9-vm -- gates/nix/desktop-a64.nix` on `aarch64`, `gates/nix/desktop-x64.nix` on `x86_64-linux`). Both architectures share [gates/nix/desktop.nix](gates/nix/desktop.nix) over a Fossil root built by `r9Image` (`virtdesktop` / `q35desktop` release kernels), with store-delivered desktop programs, fonts and wallpapers, supervised daemons, and session-owned `rio` providing per-window `/dev` files including `/dev/winname`. Pass `--set venue.display=cocoa,gl=off --set venue.gpuXres=1280 --set venue.gpuYres=800` (or `R9_XRES`/`R9_YRES`) for interactive overrides.

### Build and test

Run these from the development shell. The kernel and program builds are cross-builds; the architecture-specific unit tests use the **host** architecture.

```sh
cargo xtask build --arch aarch64 --config virtshell
cargo xtask build --arch x86-64 --config q35cpu
cargo xtask std --arch aarch64 --program rhello
cargo xtask std --arch x86-64 --program rhello

cargo xtask check
cargo xtask clippy
cargo xtask test
```

`cargo xtask test` runs `port`, `crypto`, `ds`, `venti`, `fossil`, `xtask`, the matching architecture tests, the 9P tests and selected userland cores. It repeats some tests with different configurations. Use `cargo xtask test-9p` or `cargo xtask test-user` for a focused run. [Standalone permission suites](tools/perm-suites/README.md) have their own Cargo workspace.

### QEMU checks

Choose an app with `nix run .#<app>` from the checkout root. The [project status](#project-status) section lists the checks run during the latest audit.

| Guest | App | What it exercises |
|---|---|---|
| ARM64 `virt` | `boot-r9-smoke` | Boot, shell, namespace and process lifecycle |
| ARM64 `virt` | `boot-r9-std-a64`, `boot-r9-std-suite-a64` | Native `std` programs and the upstream test suite |
| ARM64 `virt` | `boot-r9-mesh-discovery-a64` | Signed service discovery between guests |
| ARM64 `virt` | `boot-r9-mesh-two-vm-stream-a64`, `boot-r9-mesh-two-vm-stream-rekey-a64` | Remote execution over a QEMU stream link, with an optional re-key during the run |
| x86_64 `q35` | `boot-r9-smoke-x64`, `boot-r9-std-x64`, `boot-r9-std-suite-x64` | Boot and native `std` on an `x86_64-linux` host |
| x86_64 `q35` | `boot-r9-smp-stress-x64`, `boot-r9-mem-pressure-x64` | Scheduler stress and page reclaim on an `x86_64-linux` host |

For where to run the x86_64 composed gates (KVM, TCG, CI, or an amd64 container on macOS) and their known failures, see [x64 composed gates: venues](docs/r9-x64-gate-venues.md).

Identity is mesh-only: `boot-r9-auth-x64` checks domctl-issued MeshCerts, factotum's noise_ik and a sealed 9P2000.aead mount between two `x86_64` guests, and `boot-r9-cpu-session-x64` (pending the cpusrv `cpu -h` client) replaces the retired drawterm session gate. `cargo xtask gate --full` runs the moved gate apps in sequence. [r9term](tools/r9term/) is the project's own terminal client. The `riscv64` port remains a [workspace member](Cargo.toml) outside the kernel gates.

## How it works

### From a program to a remote page

A process can execute a file on a mounted server. The mount client stages sealed pages over the bulk lane. On the first fault, the architecture-specific handler decrypts the page locally without a network round trip.

```mermaid
flowchart LR
    A["exec on a mounted file"] --> B["devmnt"]
    B --> C["9P2000.aead session"]
    C --> D["Control: flush, revoke, re-key"]
    C --> E["Metadata: walk, open, stat"]
    C --> F["BulkPage: sealed image pages"]
    F --> G["Local sealed-page staging"]
    G --> H["First fault: decrypt and map"]
```

- **Transport.** A `Noise_IKpsk2` session derives [separate keys for three lanes](crypto/src/lane.rs) in each direction. The [mount client](port/src/devmnt.rs) matches replies by tag. The [sealed pager](ds/src/aead_pager.rs) feeds the [ARM64](aarch64/src/aead_fault.rs) and [x86_64](x86_64/src/aead_fault.rs) fault handlers.
- **File handles.** A sharded [fid table](port/src/fid.rs) uses a [generational slab](ds/src/slab.rs). Readers check the slot generation and retry if a writer changed the sequence while they copied it.
- **Lease coherence.** A [lease record](port/src/lease.rs) keeps up to four reader IDs inline and spills larger sets to a Roaring bitmap. A writer revokes the other readers' leases. A missed acknowledgement fences the silent client without dropping the shared connection.
- **Union mounts.** The [lookup coordinator](port/src/union.rs) skips static layers whose filters rule out a name, always probes dynamic layers and caches the winning route. Priority wins; completion order breaks ties.

### Memory and storage

[Roaring bitmaps](ds/src/roaring.rs) track physical page pools. The [page cache](port/src/pagecache.rs) uses [frame-backed](port/src/framestore.rs) hash tables with [64-byte home headers and overflow storage](ds/src/tpht/). Clean image pages can be dropped and read again. A written data page leaves the image cache; the [pager](port/src/pageout.rs) can reclaim private pages through [compressed swap](port/src/swap.rs). `#c/sysstat` reports per-CPU activity and `#c/swap` reports memory counters.

[Fossil](fossil/) provides a mutable filesystem and [Venti](venti/) stores content addressed by BLAKE3 scores. The [permission suites](tools/perm-suites/README.md) exercise file sharing, leases, federation, mail and chat in process. The [minimega cluster topology](tools/perm-suites/cluster_topology.mm) describes a separate deployment. The 300 TiB Venti scale check is manual-only.

### Identity and permissions

The [isolated session guide](docs/certified-sessions.md) covers opt-in certified mounts, wide identities, persistent rio logins, and live two-guest ARM64 migration. Ordinary sessions still use raw transfers; sparse and LZ4 modes require explicit selection.

`MeshCert` identifies a peer. [Role-based access control](docs/r9-rbac-stacked-acl-spec.md) determines what that peer can do. `domctl rbac` compiles a signed `R9RBAC01` policy. Roles can inherit grants, narrow access and impose non-overridable denies. A provider ceiling limits the permissions a federated identity can receive.

[Roads](docs/r9-roads-federated-identity-spec.md) lets domains share an identity issuer while retaining local policy. The [server](sys/src/libstd_r9/examples/roadssrv/) supports threshold signing with FROST. The federation suite exercises a two-of-three ceremony, mapped user IDs and revocation.

For implementation details, see [How it works](HowItWorks.md), the [unsafe code audit](UNSAFE-AUDIT.md) and the [9P2000.aead specification](.planning/rfc-9p2000-aead.md).

## Project status

**Phase 18: post-retirement audit.** The [audit plan](.planning/phases/18-post-retirement-audit-dead-code-and-comment-cleanup/18-PLAN-INDEX.md) covers correctness fixes, dead-code removal, comments and documentation. Wave 3 merged at `4b82766c`. All six Wave 4 reviews finished at `34ec05da`, with comment-only changes across 431 files.

At that checkpoint on **Darwin arm64**, `cargo xtask check`, `cargo xtask clippy` and `cargo xtask test` passed (3,187 passes across runs, 6 ignored). The ARM64 QEMU smoke test passed. The x86_64 host tests did not run there. The [live issue ledger](.planning/WINDOWS.md) distinguishes earlier verification from this checkpoint.

| Work | What landed and where to find the evidence |
|---|---|
| Kernel and runtime (Phases 1–5, 7–9, 17) | Cross-build harness, SMP, stack-safe notes, paging, swap and native ELF64. See the [per-CPU accounting report](.planning/phases/08-smp-scale-out-and-deferred-verification/08-SMP14-REPORT.md), [x86_64 scale-out review](.planning/phases/08-smp-scale-out-and-deferred-verification/08-X8664-REVIEW.md) and [upstream `std` results](sys/src/libstd_r9/upstream/RESULTS.md). Matching the suite's expected counts includes known failures and ignored tests. |
| Mesh (Phase 6) | [Signed discovery](.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-13-SUMMARY.md) passed on ARM64 HVF and TCG. [BulkPage remote execution](.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-14-SUMMARY.md) staged 45 pages and faulted on demand in the ARM64 two-guest test. `migd` also stages sealed pages. |
| Devices and userland (Phases 10–12) | Phase 12 completed the [image manifest](xtask/manifests/) swaps at `5ec783d0`. The boot chain, `rc`, base commands and desktop programs are built from [Rust sources](sys/src/libstd_r9/examples/). |
| Storage and graphics (Phases 13–14) | Fossil and Venti servers, permission suites, VirtIO GPU, drawing and input. The native ARM64 `rio` desktop gained per-window devices at `ad074146`. The 2D desktop is separate from the [Venus graphics library](sys/src/lib/r9-venus/). |
| Toolchain and retirement (Phases 15–16) | [APEX](vendor/apex/) and [stage-0 tooling](tools/r9-toolchain/STAGE0-SELFHOST.md) support cross-building. **r9 is not self-hosting yet.** Phase 16 removed the external Harvey flake input and build dependency; the [retirement checks](tools/retire-check/README.md) cover the remaining bootstrap boundary. |
| Desktop customization | The [operator guide](docs/r9-desktop-customization.md) covers `services.desktop` themes, wallpaper, effects, shell font, mouse bindings, scrolling and live reload. |
| Related work | [Desktop and Android terminal](tools/r9term/), [two-VM migration harness](gates/mig/README.md) using `#P/cc`, [network audio](docs/r9-network-audio.md) and [virtualization](docs/r9-virtual-machines-and-linux-subsystem.md). |

## Developer reference

Run `cargo xtask help` or `cargo xtask <command> --help` for flags. Image assembly resolves tree-relative inputs under `sys/bootstrap` and builds [r9-mkpaqfs](tools/r9-mkpaqfs/) on demand. Use `--mkpaqfs <path>` to override the archive writer.

```sh
# Assemble the ARM64 boot filesystem without starting QEMU
cargo xtask image --arch aarch64 --image bootfs

# Check both bootstrap trap-frame headers and the generated rfork flags
cargo xtask ureg-check
cargo xtask rfork-header --check

# Lint the kernel configurations used by the composed images
cargo xtask clippy --arch aarch64 --config virtshell
cargo xtask clippy --arch x86-64 --config q35cpu

# Additional checks outside the regular host suite
cargo xtask miri --seeds 16
cargo test --manifest-path tools/perm-suites/Cargo.toml
cargo run --manifest-path tools/retire-check/Cargo.toml -- --root . --strict
```

The Miri command exercises `ds/src/tpht` with a reduced seed count (default: 64). The [retirement checker](tools/retire-check/) exits nonzero in strict mode if any of `RETIRE-01` through `RETIRE-05` remains open.
