# r9

**Plan 9 from Bell Labs, reimagined in safe Rust.**

<p align="center">
  <img src="docs/img/plan-r.svg" alt="A TOP SECRET dispatch sheet bearing a large boxed letter R: Plan R authenticated, proceed with r9" width="520">
</p>

r9 is a multi-core Plan 9 kernel, authenticated `9P2000.aead` mesh fabric, and native Rust standard library (`libstd_r9`). It boots a full Plan 9 environment (`init` → `paqfs` → `rc` → `cpu` / `drawterm` → `rio`) on QEMU `q35` (`x86_64`) and `virt` (`aarch64`), and runs ordinary Rust `std` binaries compiled directly to static ELF64 over Plan 9 system calls.

---

## Historical Lineage

r9 builds on two generations of Plan 9 engineering while replacing legacy C internals with memory-safe Rust and cache-conscious data structures:

1. **Plan 9 from Bell Labs (1990s–2000s)** — Invented per-process namespaces, *everything is a file* (`#` kernel devices), `rfork`, `factotum`, and the 9P network file protocol.
2. **Harvey OS (2015–present)** — Modernized Plan 9 for 64-bit architectures and modern toolchains. Today Harvey provides r9's compatibility oracle and bootstrap userland while Rust replacements land incrementally.
3. **r9 (this project)** — Rewrites the kernel and userland in `#![forbid(unsafe_code)]`-first Rust, upgrades 9P to a mutually authenticated multi-lane mesh (`9P2000.aead` over `Noise_IKpsk2`), ships an upstream Rust `std` overlay (`libstd_r9`), and replaces ad-hoc kernel tables with succinct, lock-free, and SIMD-accelerated data structures.

```mermaid
flowchart LR
    P9["Plan 9 (Bell Labs)<br/>9P, namespaces, rfork, factotum"]
    HV["Harvey OS<br/>64-bit port &amp; bootstrap userland"]
    subgraph R9["r9 — Safe-Rust Kernel &amp; Mesh OS"]
        direction TB
        K["SMP Kernel (x86_64 &amp; aarch64)<br/>#c #d #e #s #| #p #¤ #S #l #I #M #m"]
        DS["ds/ &amp; crypto/ Foundations<br/>TPHT, Roaring SIMD, Seqlock Slab, Noise_IKpsk2"]
        STD["libstd_r9 + Native ELF64 Userland<br/>factotum, domctl, enrollsrv, cpusrv, roadssrv, r9term"]
        K --> DS --> STD
    end
    P9 --> HV --> R9
```

---

## Capabilities at a Glance

| Layer | What Is Built Today |
|---|---|
| **Kernel & SMP** | Dual-arch `-smp 2` on `x86_64` (`q35`, APIC/TSC-deadline, AVX/XSAVE) and `aarch64` (`virt`, PSCI, GICv2/v3 DTB, HVF & TCG). Ranked `IrqSpinLock`s, work-stealing per-CPU `RunQueues`, zero-IPI epoch TLB shootdowns, `kproc` workers, and full exit reaping. |
| **Memory & Reclaim** | Demand paging, Roaring page pools (`clean`/`dirty`/`pinned`) with AVX2/NEON SIMD, Flattened-TPHT clock-sweep page cache, lazily shared `segattach` segments, `RFSTACK` for scoped threads, LZ4+CRC32C compressed-RAM swap (`#c/swap`), and 2 MiB block promotion. |
| **Devices & Storage** | `#c` (console, `#c/bintime`, `#c/sysstat`, `#c/swap`, `#c/urandom`), `#d`, `#e`, `#s`, `#|`, `#p`, `#¤` (`devcap`), `#S` (modern `virtio-blk` with >4 GiB BAR/DMA persistence), `#l` (`virtio-net`), `#I` (dual-stack IPv4/IPv6 TCP & UDP, `NCONV=64`), `#M` (`devmnt`), `#m` (concurrent mesh exporter/dialer). |
| **`9P2000.aead` Mesh** | Multi-lane authenticated 9P (`Control`/`Metadata`/`BulkPage`), 2-stage Header+Payload MAC, `Noise_IKpsk2` + 152B Ed25519 `MeshCert` + Roaring CRLs, in-band re-key, legacy bounce gateway (`RFNOLEGACY`), `Tcompound`, `Tstream`, `Treclaim`, per-client fenced `LeaseRecord`s, `EXT_QID_VOLATILITY`, and parallel union coordinator (`port/src/union.rs`). |
| **Native `libstd_r9`** | Phase 9 complete on both `x86_64` & `aarch64`: 29-file `std` overlay (fs, net v4/v6, threads/scope, sync, process, env, time, `>=2 MiB` segattach alloc, `std::os::fd`, `std::os::r9`). Native static **ELF64** loader (`STD-K06`). **29/29** std/upstream suite binaries green on KVM, HVF, and TCG. |
| **Rust Daemons & Tracks** | `factotum` (`p9sk1` + `noise_ik`), `domctl` (CA/certs/CRLs + QR invite + `rbac`), `r9-9p`, `r9-rbac`, `r9-roads`, plus host cores for `enrollsrv`, `cpusrv`, `roadssrv`, and `tools/r9term/` (Android terminal). |
| **Safety Boundary** | Crate-level `#![forbid(unsafe_code)]` on `crypto/`; per-module `#[forbid(unsafe_code)]` across `ds/` (2 unsafe modules) and `port/` (4 named floors); `undocumented_unsafe_blocks = deny` workspace-wide; mechanically tracked in `UNSAFE-AUDIT.md`. |

> Right now, r9 is not self-hosting. For deep internals, see [`HowItWorks.md`](HowItWorks.md) and [`sys/src/libstd_r9/README.md`](sys/src/libstd_r9/README.md).

---

## Novel Data Structures in r9

Classic kernels rely on linked lists, coarse hash chains, and global locks that fragment caches and stall across cores. r9 centralizes its hot paths onto **four reusable, `#![no_std]` data structures** in [`ds/`](ds/src/lib.rs) and [`port/src/framestore.rs`](port/src/framestore.rs):

### 1. Roaring Bitmaps (AVX2 / NEON) & Frame-Backed TPHT

- **Roaring Bitmaps (`ds/src/roaring.rs`, `setops_simd.rs`):** Compressed 32-bit integer sets backed by array, bitmap, and run containers with hand-tuned AVX2 and NEON set kernels. One primitive powers physical page pools (`clean` / `dirty` / `pinned`), 2 MiB `SuperpageResidency`, per-fid `dirty_blocks`, certificate revocation lists (`revoked.roar`), `#m` `healthy_replicas`, and union directory skip filters.
- **Succinct Flattened & Chained TPHT (`ds/src/tpht/`, `port/src/framestore.rs`):** Two-Phase Hash Tables backed directly by 4 KiB physical frames via a **geometric chunk spine** (16B, 32B, and 64B inline slots) rather than the fixed kernel heap. Every lookup probes a single cache line, carries an inline 4-bit clock/age tag for eviction, and is verified under Miri across 64 seeds.

```mermaid
flowchart TB
    subgraph PHYS["Physical Memory &amp; Page Cache"]
        direction LR
        RB["Roaring Page Pools<br/>(AVX2 / NEON SIMD)<br/>clean | dirty | pinned | 2 MiB residency"]
        TPHT["Flattened TPHT (palloc.hash)<br/>Frame-backed geometric spine<br/>Inline 4-bit clock-sweep victim"]
        SWAP["Compressed Swap (#c/swap)<br/>kproc pager · zero-IPI epoch<br/>4 KiB LZ4 + CRC32C"]
        RB -- "page state &amp; superpage promotion" --> TPHT
        TPHT -- "coldest entry in 1 cache line" --> SWAP
        SWAP -- "fault restore" --> TPHT
    end

    subgraph REUSE["Same Primitives Reused Across the Mesh"]
        direction LR
        CRL["revoked.roar<br/>O(1) serial CRL"]
        LEASE["64B LeaseRecord<br/>8-word TPHT spine"]
        UNION["32B UnionRouteEntry<br/>4-word TPHT spine + Roaring skip filter"]
        VENTI["Phase 13 Venti Index<br/>Chained-TPHT BLAKE3 scores"]
    end

    TPHT -. "shared table engine" .-> LEASE
    TPHT -. "shared table engine" .-> UNION
    TPHT -. "chained variant" .-> VENTI
    RB -. "shared set engine" .-> CRL
    RB -. "shared set engine" .-> UNION
```

---

### 2. Lock-Free Seqlock `Slab` & Multi-Lane `9P2000.aead`

- **Boehm Seqlock Generational `Slab` (`ds/src/slab.rs`):** Sharded `FidTable` where readers inspect an even/odd sequence word and generation counter without acquiring a write lock on the lookup path, preventing `FidTable` contention from serializing concurrent I/O.
- **3-Lane Authenticated Framing (`crypto/src/lane.rs`, `port/src/chan/`):** A single `Noise_IKpsk2` + `MeshCert` session derives independent keys for three prioritized lanes (`Control` > `Metadata` > `BulkPage`), drained by an O(1) `LaneScheduler` so bulk page transfers can never starve lease revocations, flushes, or in-band re-keys.

```mermaid
flowchart LR
    APP["Process / devmnt<br/>9P RPC, Tcompound, Tstream"]
    SLAB["Sharded FidTable<br/>Seqlock Generational Slab<br/>(lock-free read path)"]
    SCHED["O(1) LaneScheduler"]
    L0["Lane 0: Control<br/>Tlease_revoke · Re-key · Tflush"]
    L1["Lane 1: Metadata<br/>9P RPC · Tcompound · Treclaim"]
    L2["Lane 2: BulkPage<br/>4 KiB pages · Tstream credits"]
    WIRE["9P2000.aead Wire<br/>16B Header MAC + ChaCha20 + 32B Payload MAC<br/>Noise_IKpsk2 · MeshCert · revoked.roar"]

    APP --> SLAB --> SCHED
    SCHED --> L0 & L1 & L2
    L0 & L1 & L2 --> WIRE
```

---

### 3. Adaptive `ClientSet`, Per-Client Fenced Leases & Parallel Union Mounts

- **Inline-to-Roaring `ClientSet` (`ds/src/clientset.rs`, `port/src/lease.rs`):** Every 64-byte `LeaseRecord` in the TPHT embeds up to 4 reader IDs directly inline (`Empty` → `Single` → `Inline[4]`, **zero heap allocations**) and spills transparently into a Roaring bitmap for large reader cohorts. On a conflicting write, the server sends `Tlease_revoke` over `Lane 0` to `sharers \ {writer}`. If one reader vanishes, a 5 s timeout fences **only that `client_id`** without dropping the pooled node connection.
- **Speculative Parallel Union Coordinator (`port/src/union.rs`):** Each union layer maintains a Roaring `entry_hashes` skip filter and a 32-byte aged `UnionRouteEntry` cache. Lookups skip layers whose filter misses, probe surviving layers in parallel, commit highest-priority (or earliest-answer on ties), and mark slow `MNT_MESH_SOFT` replicas degraded until keepalive recovery.

```mermaid
flowchart TB
    subgraph LEASE["Distributed Lease Coherence (port/src/lease.rs)"]
        direction LR
        CS["ClientSet inside 64B LeaseRecord<br/>0–4 readers: inline (0 alloc)<br/>&gt;4 readers: Roaring spill"]
        REV["Conflicting Write<br/>Tlease_revoke → sharers &#92; {writer}"]
        ACK["Rlease_ack: flush dirty_blocks<br/>Timeout (5s): fence unresponsive client_id only"]
        CS --> REV --> ACK
    end

    subgraph UNION["Parallel Union Lookup (port/src/union.rs)"]
        direction LR
        WALK["Twalk(dir, name)"]
        SKIP["Roaring entry_hashes<br/>Skip non-matching layers"]
        PROBE["Parallel Probes<br/>Highest priority wins<br/>MNT_MESH_SOFT degrades slow peers"]
        CACHE["32B UnionRouteEntry<br/>TPHT cache w/ 4-bit age"]
        WALK --> SKIP --> PROBE --> CACHE
    end
```

---

## Quick Start

Enter the pinned Nix devshell (pinned nightly Rust, `llvm-tools`, QEMU 11.1.2, and lazy Harvey artifact paths):

```sh
nix develop
```

Build a kernel, compile a native static ELF64 Rust `std` program, run the host test suite (2,300+ tests), and boot the `-smp 2` gates:

```sh
# Build kernels
cargo xtask build --arch x86-64 --config q35cpu
cargo xtask build --arch aarch64 --config virtshell

# Build a native ELF64 Rust std binary
cargo xtask std --arch x86-64 --program rhello
cargo xtask std --arch aarch64 --program rhello

# Run host tests & 9P/mesh pins
cargo xtask test
cargo xtask test-9p

# Boot native std & multi-VM mesh gates in QEMU (-smp 2)
nix run .#boot-r9-std-x64
nix run .#boot-r9-std-a64
nix run .#boot-r9-mesh-two-vm-stream-a64
```

---

## Roadmap

### Milestone Summary

| Milestone | Scope | Status |
|---|---|---|
| **v3.0** | Cross-build harness, design lock, `crypto/`, `ds/`, `9P2000.aead` baseline | **Complete** (Phases 1–4) |
| **v3.1** | `-smp 2` SMP, Roaring/TPHT memory pools, `9P2000.aead` mesh, notes & `riscv64` | **In progress** (Phase 5 done; Phase 6 Wave 2 / Owner Stop 2; Phase 7 next) |
| **v3.2** | Compressed-RAM swap & 2 MiB blocks (Phase 17), `libstd_r9` + ELF64 (Phase 9), >2-CPU SMP (Phase 8) | **2 of 3 complete** (Phases 9 & 17 done; Phase 8 open) |
| **v3.3** | Track P Harvey userland port (devices → base CLI → `sam`/`rio`/`upas`) | **Planned** (Phases 10–12) |
| **v3.4** | BLAKE3 Venti + Fossil storage (`#S` `virtio-blk` landed; `venti/` + `fossil/` engine core host-tested) & `#G` VirtIO-GPU Venus | **Started** (`13-01`–`13-08` done; `13-09` manual gate; Phase 14) |
| **v4.0** | Native `rustc`/`rust-lld`/Clang self-hosting & Harvey retirement | **Planned** (Phases 15–16) |
| **Parallel** | **Track M** (`r9term` Android + QR enrollment) & **Track R** (RBAC + `roads` federation) | **Active** (core Rust crates landed on `main`) |

### Phase Breakdown

- [x] **Phases 1–5:** Cross-build harness, golden `drawterm`→`rio` gate, `crypto/` & `ds/` foundations, `9P2000.aead` wire baseline, `-smp 2` on `x86_64` & `aarch64`, seqlock-slab `FidTable`, Roaring SIMD page pools, TPHT page cache
- [x] **Phase 17:** Clock-sweep page cache, `kproc` pager, zero-IPI epoch LZ4/CRC32C swap (`#c/swap`), 2 MiB block class
- [x] **Phase 9 (`libstd_r9`):** Native Rust `std` overlay, static ELF64 loader (`STD-K06`), `std::os::{fd,r9}`, `r9-9p`, **29/29** std/upstream suite binaries on `x86_64` & `aarch64`
- [ ] **Phase 6 — Distributed `9P2000.aead` Mesh & Service Discovery:**
  - [x] `06-01`–`06-02`: Rust `factotum` on `x86_64` and `aarch64` (`USER-05`)
  - [x] `06-03`–`06-05`: Multi-lane wire, 2-stage MAC, `Noise_IKpsk2`, 152B `MeshCert`, Roaring CRLs, `domctl` CLI (`DIST-13`, `DIST-14`)
  - [x] `06-06`–`06-07`: `exportfs`, TCP/mesh `devmnt`, legacy bounce gateway + `RFNOLEGACY` (`DIST-07`)
  - [ ] `06-08`: Two-VM & three-VM mesh gates (`socket_vmnet`, QEMU `stream`, CRL, live re-key, `vde` chain & star green on aarch64 HVF/TCG; x86_64 CI leg pending)
  - [x] `06-09`–`06-10`: `Tcompound`, bidirectional `Tstream` + O(1) `LaneScheduler`, `Treclaim`, geometric TPHT spine, 64B `LeaseRecord`, `EXT_QID_VOLATILITY`, concurrent `#m` exporter, `NCONV=64` (`DIST-01`–`DIST-05`)
  - [ ] `06-11`: Parallel union mounts (`port/src/union.rs`), `#m` `healthy_replicas`, `#M` ring bypass & transport rebind *(core host-pinned; Owner Stop 2 open)*
  - [ ] `06-12`–`06-13`: Multicast RX, `devip` background poll `kproc`, link-change IRQ, IPv6 SLAAC, signed 208B `MeshBeaconV1` (`examples/{beacon,discover}`)
  - [ ] `06-14`: `BulkPage` zero-copy sealed-frame demand pager (`ds/src/aead_pager.rs`, `{x86_64,aarch64}/src/aead_fault.rs`)
- [ ] **Phases 7 & 8:** Stack-safe note delivery, `riscv64` SMP sync, 8-way SMP soak, `#c/sysstat` accounting, WINDOWS ledger closures
- [ ] **Phases 10–12 (Track P):** Safe-Rust kernel device parity (`#c #d #e #s #| #I #p`), base CLI (`rc`, `bind`, `mount`, `cat`, `echo`, `ls`), complex userland (`sam`, `rio`, `upas`; `6c`/`6a`/`6l` + APE kept as bootstrap binaries)
- [ ] **Phase 13 — Storage Engine & Cluster Permission Suites:**
  - [x] `13-01`: Modern `virtio-blk` + `#S` (`devsd`) with persistence gates and >4 GiB BAR/DMA support
  - [x] `13-02`–`13-08`: Host-tested `venti/` (BLAKE3 scores, Chained-TPHT index, 64-byte tags, `structured-zstd`, GC/TRIM) and `fossil/` (file tree, directories, Son/Father snapshots) crates; `ventitest`'s four `#S` legs staged in the chain image with `THIRD_PARTY_LICENSES.md`
  - [ ] `13-09`: The live 300 TiB gate (`boot-r9-venti-scale-x64`) and the records — driver and flake app built as a manual harness; by the owner's D-35 there is no CI job and no 300 TiB or 1 TiB run in CI (the owner has no hardware that backs a 300 TiB image; CI stays fast and cheap). STOR-09/11/12's live legs remain unrun, and the permission suites remain; STOR-13's engine/UEFI half and STOR-10's kernel-heap half are deferred
- [ ] **Phase 14 — Graphics:** native `devdraw`, `#G` VirtIO-GPU Venus, host VRAM blit, and a hardware-rendered triangle in `rio`
- [ ] **Phases 15–16:** Native `rustc`/`rust-lld`/APEX+Clang self-hosting and read-only Harvey retirement

### Parallel Tracks (Decoupled from Core Kernel Waves)

- [ ] **Track M — Mobile Terminal (`r9term`) & Mesh Enrollment:** `crypto::cert::verify_chain`, `domctl invite` QR, `enrollsrv`, `cpusrv`, and `tools/r9term/` (`r9term-{proto,draw,vfs,android-ffi}`) Rust cores merged to `main`; Kotlin/Compose Android app, `wgpu` presenter, and sealed `#|` mux remaining (`docs/r9term-*.md`, `docs/cert-verify-chain-design.md`, `docs/domctl-qr-invite-design.md`, `docs/enrollsrv-claim-responder-design.md`, `docs/cpusrv-r9cpu-daemon-design.md`)
- [ ] **Track R — Sovereign RBAC & `roads` Federation:** `r9-rbac`, `domctl rbac` lossless CST mutator, `r9-roads` verifier, and `roadssrv` wire/PoP/CRL/single-operator core landed on `main`; FROST $k$-of-$n$ co-signing, 9P VFS, `exportfs`, and Phase 13 Fossil hooks remaining (`docs/r9-rbac-stacked-acl-spec.md`, `docs/r9-domctl-rbac-design.md`, `docs/r9-roads-federated-identity-spec.md`, `docs/r9-roadssrv-daemon-design.md`)

---

## Developer Reference

<details>
<summary><strong><code>cargo xtask</code> Command Matrix (24 commands)</strong></summary>

Run `cargo xtask help` or `cargo xtask <cmd> --help` for full flags.

#### Build & Inspection
| Command | Key Flags | Purpose |
|---|---|---|
| `build` | `--arch <x86-64\|aarch64\|riscv64>`, `--config <name>`, `--debug\|--release` | Build the kernel for an architecture and profile. |
| `dist` | `--arch`, `--config`, `--debug\|--release` | Package a bootable/multibootable kernel image (`llvm-objcopy`). |
| `check` | `--json`, `--verbose` | Run `cargo check` across workspace crates and kernel targets. |
| `clippy` | `--arch`, `--config`, `--debug\|--release` | Run `clippy` with workspace lints (`undocumented_unsafe_blocks = deny`). |
| `expand` / `kasm` | `--arch`, `--debug\|--release` | Expand kernel macros or emit kernel assembly. |
| `symbolize` | `<elf> <pc>...` | Demangle fault PCs from an r9 binary's `.symtab` (symbols, no DWARF). |
| `clean` | — | Run `cargo clean`. |

#### Host Verification & Contracts
| Command | Key Flags | Purpose |
|---|---|---|
| `test` | `--debug\|--release`, `--json` | Run the full host test suite (`port`, `ds`, `crypto`, `xtask`, `aarch64`, `test-9p`, `test-user`). |
| `test-9p` | — | Run `9P2000.aead` wire, transport, lease, union, and `FidTable` pins. |
| `test-user` | — | Run host tests for pure Rust userland cores (`factotum`, `domctl`, `r9-9p`, `cmdlib`, etc.). |
| `miri` | `--seeds <N>` (default `64`) | Run Miri over `ds/src/tpht` with `-Zmiri-many-seeds=0..N`. |
| `ureg-check` | — | Verify Harvey's `ureg.h` headers match r9's pinned trap-frame layouts. |
| `rfork-header` | `--check` | Generate or check `sys/include/rfork.h` against `port/src/rfork.rs`. |

#### QEMU, Images & Gates
| Command | Key Flags | Purpose |
|---|---|---|
| `qemu` | `--arch`, `--config`, `--gdb`, `--kvm`, `--accel <tcg\|kvm\|hvf>`, `--cpu` | Build and boot r9 interactively under QEMU. |
| `boot-test` | `--arch`, `--config`, `--accel`, `--cpu` | Boot on a serial socket and assert ordered boot markers. |
| `gate` | `--arch`, `--full`, `--vmnet`, `--stream`, `--stream-crl`, `--stream-rekey`, `--three-vm-vde`, `--accel` | Run golden-invariant (`drawterm`→`rio`) and multi-VM mesh gates. |
| `initrd` / `image` | `--arch`, `--image <name>`, `--compare-reference`, `--libraries` | Assemble paqfs boot/root images from `xtask/manifests/` with drift checks. |

#### `libstd_r9` & Upstream Std Suite
| Command | Key Flags | Purpose |
|---|---|---|
| `std` | `--arch`, `--program <name>`, `--test <pkg>` | Apply the r9 overlay to `rust-src`, build `-Zbuild-std`, emit static ELF64. |
| `std-upstream-manifest` | — | Regenerate `xtask/manifests/{amd64,arm64}/suite.toml`. |
| `suite-args` / `suite-check` / `std-upstream-report` | `--arch`, `<CAPTURE>` | Print suite args, judge console captures against `PINS` (29/29), or update `RESULTS.md`. |

</details>

<details>
<summary><strong>Selected Nix Gate Apps (<code>flake.nix</code>)</strong></summary>

- **aarch64 (`virt`, `-smp 2`):** `boot-r9-smoke`, `boot-r9-tier1`, `boot-r9-net-smoke`, `boot-r9-cpu`, `boot-r9-smp-stress`, `boot-r9-mem-pressure`, `boot-r9-swap`, `boot-r9-sd`, `boot-r9-std-a64`, `boot-r9-std-suite-a64`, `boot-r9-mesh-two-vm-a64`, `boot-r9-mesh-two-vm-stream-a64`, `boot-r9-mesh-two-vm-stream-crl-a64`, `boot-r9-mesh-two-vm-stream-rekey-a64`, `boot-r9-mesh-two-vm-vmnet-a64` (macOS), `boot-r9-mesh-three-vm-vde-a64`.
- **x86_64 (`q35`, `-smp 2`):** `boot-r9-x64`, `boot-r9-smoke-x64`, `boot-r9-tier1-x64`, `boot-r9-auth-x64`, `boot-r9-services-x64`, `boot-r9-churn-x64`, `boot-r9-net-smoke-x64` (`-high-bar`, `-high-frames`, `-iommu`, `-uefi`, `-heap-growth`, `-soak`), `boot-r9-smp-stress-x64`, `boot-r9-mem-pressure-x64`, `boot-r9-swap-x64`, `boot-r9-sd-x64`, `boot-r9-sd-high-frames-x64`, `boot-r9-large-memory-x64`, `boot-r9-std-x64`, `boot-r9-std-suite-x64`, `boot-r9-legacy-9p-x64`, `boot-r9-mesh-two-vm-x64`.

</details>

<details>
<summary><strong>Runtime Dependencies, QEMU Profiles &amp; Raspberry Pi 4 Netboot</strong></summary>

#### Environment Contract
- **Nix (recommended):** `nix develop` provides pinned nightly Rust, `llvm-tools`, QEMU 11.1.2, and lazy `R9_HARVEY_DIR_{ARM64,AMD64}` / `R9_MKPAQFS` exports.
- **Outside Nix:** Requires `llvm-objcopy` (`rustup component add llvm-tools` or `OBJCOPY=...`) and `qemu-system-{x86_64,aarch64}` on `PATH`. Harvey resolves via `R9_HARVEY_DIR`, `R9_HARVEY_DIR_{ARM64,AMD64}`, or `HARVEY_SRC` (no implicit `../harvey` default).
- **Sandboxed package:** `nix build .#kernel-virt` builds the `aarch64` `virtshell` ELF alongside both `virt-gicv2.dtb` and `virt-gicv3.dtb`.

#### QEMU Profiles
| Arch | Profile | Command |
|---|---|---|
| `aarch64` | `raspi3b` / `raspi4b` | `cargo xtask qemu --arch aarch64 [--config raspi4b]` |
| `aarch64` | `virt` (interactive / boot-tests) | `cargo xtask qemu --arch aarch64 --config virt` · `cargo xtask boot-test --arch aarch64 --config virt` |
| `aarch64` | `virtshell` (`bootfs` → `/bin/rc`) | `nix run .#boot-r9-smoke` |
| `x86-64` | `q35` / `q35cpu` (`drawterm`→`rio`) | `cargo xtask qemu --arch x86-64 [--kvm]` · `cargo xtask gate` |
| `riscv64` | `virt` | `cargo xtask qemu --arch riscv64` |

#### Running on Real Hardware (Raspberry Pi 4)
r9 has booted on Raspberry Pi 4 (prints `r9` via miniuart). With a TFTP server configured for your netboot directory:

```sh
cargo xtask dist --arch aarch64 --verbose && cp target/aarch64-unknown-none-elf/debug/aarch64-qemu.gz ../netboot/kernel8.img
```

In `config.txt`:

```ini
enable_uart=1
core_freq_min=500
```

</details>
