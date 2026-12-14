# r9

**Plan 9 from Bell Labs, reimagined in safe Rust.**

<p align="center">
  <img src="docs/img/plan-r.svg" alt="A TOP SECRET dispatch sheet bearing a large boxed letter R: Plan R authenticated, proceed with r9" width="520">
</p>

r9 is a multi-core Plan 9 kernel, authenticated `9P2000.aead` mesh fabric, and native Rust standard library (`libstd_r9`). It boots a full Plan 9 environment (`init` → `paqfs` → `rc` → `cpu` / `drawterm` → `rio`) on QEMU `q35` (`x86_64`) and `virt` (`aarch64`), and runs ordinary Rust `std` binaries compiled directly to static ELF64 over Plan 9 system calls.

> **Harvey is retired and archived read-only (Phase 16).** The `inputs.harvey` flake input, the
> `vendor/harvey/` tree and every composed gate's Harvey dependency are
> gone; the last Harvey pin (`c697666`) is archived read-only. The six
> carried Plan 9 compilers and their headers live in
> [`sys/bootstrap/`](sys/bootstrap/), and [`tools/r9term`](tools/r9term/)
> replaces the legacy Harvey drawterm.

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
        K["SMP Kernel (x86_64, aarch64 &amp; riscv64)<br/>#c #d #e #s #| #p #¤ #S #l #I #M #m · #G #i #V #A cores"]
        DS["ds/ &amp; crypto/ Foundations<br/>TPHT, Roaring SIMD, Seqlock Slab, Noise_IKpsk2"]
        STD["libstd_r9 + Native ELF64 Userland (45 crates) &amp; vendor/apex<br/>rio, acme, sam, upas, chat-rs, fossilsrv, r9sl, r9-infer, r9term"]
        K --> DS --> STD
    end
    P9 --> HV --> R9
```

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
        VENTI["Venti CAS Index (landed)<br/>Chained-TPHT BLAKE3 scores"]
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

- **Inline-to-Roaring `ClientSet` (`ds/src/clientset.rs`, `port/src/lease.rs`):** Every 64-byte `LeaseRecord` in the TPHT embeds up to 4 reader IDs directly inline (`Empty` → `Single` → `Inline[4]`, **zero heap allocations**) and spills transparently into a Roaring bitmap for large reader cohorts, supporting atomic pooled-cohort `swap_client` for revoke-free live migration (`Treclaim(LIVE_SWAP)`). On a conflicting write, the server sends `Tlease_revoke` over `Lane 0` to `sharers \ {writer}`. If one reader vanishes, a 5 s timeout fences **only that `client_id`** without dropping the pooled node connection.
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

## Cluster Topologies, Sovereign RBAC & `roads` Federation

### 1. Cluster Testing Topologies

r9 validates distributed 9P semantics across two tiers: lightweight **unprivileged 2-VM and 3-VM L2 gates** (`socket_vmnet`, QEMU `stream`, and `vde_switch` star/chain topologies) for fast CI/developer loops, and a **12-node multi-tier mesh testbed** (`minimega` + out-of-band `/dev/virtio-ports/cc` via `r9-cc`) for storage, permission, and live-migration suites.

```mermaid
flowchart TB
    subgraph L2["Live 2-VM &amp; 3-VM L2 Gates (vde_switch / stream / socket_vmnet)"]
        direction LR
        A["Node A (169.254.9.1:564)<br/>Concurrent #m exporter + factotum"]
        B["Node B (169.254.9.2)<br/>Mount A · exec remote ELF64<br/>Live re-key · Tlease_revoke"]
        C["Node C (169.254.9.3)<br/>Star: mounts A concurrently<br/>Chain: mounts B:565"]
        B -- "Noise_IKpsk2 + 9P2000.aead" --> A
        C -- "star leg" --> A
        C -. "chain leg" .-> B
    end

    subgraph MM["12-Node Multi-Tier Mesh Testbed (minimega + r9-cc)"]
        direction TB
        DA["Authority Tier: da01<br/>domctl · MeshCert · revoked.roar · R9RBAC01"]
        subgraph STOR["Storage Tier"]
            direction LR
            FOS["fossil01<br/>Mutable FS · Leases · RBAC"]
            VEN["venti01..03<br/>BLAKE3 CAS · StatelessCap"]
            FOS --> VEN
        end
        subgraph COMP["Compute Tier"]
            CPU["cpu01..06<br/>factotum · migd · r9sl · r9-infer"]
        end
        subgraph TERM["Terminal Tier"]
            TRM["term01..02<br/>rio · r9-gpui · #G Venus · #A audio"]
        end
        CC["Out-of-Band Control<br/>/dev/virtio-ports/cc (r9-cc)"]

        DA -. "signed CRL &amp; QTLEASED rbac.policy" .-> FOS & CPU
        TRM -- "9P2000.aead" --> CPU -- "9P2000.aead / Tstream" --> FOS
        CC -. "orchestration (zero in-band perturbation)" .-> DA & STOR & COMP & TERM
    end
```

---

### 2. Sovereign RBAC Configuration & Stacked Inheritance (`R9-RBAC-01`)

Cryptographic identity (`MeshCert`) is decoupled from day-to-day authorization (`/cfg/r9/rbac.nix`). Roles form an acyclic inheritance graph with additive `grant`, subtractive `narrow`, non-overridable `guardrailDeny`, and cryptographic provider ceilings (`allowedPermCeiling`). `domctl rbac` compiles the DAG into a signed `R9RBAC01` binary artifact pushed over `QTLEASED` so demotions take effect immediately across open handles with zero certificate churn.

```nix
{
  networking.domain = "lab.r9";
  mesh.rbac = {
    roles = {
      viewer.acls."/proj"   = { grant = [ "walk" "read" "stat" "lease_read" ]; };
      engineer = {
        includes = [ "viewer" ];
        acls."/proj"        = { grant = [ "write" "create" "lease_write" ]; };
        acls."/proj/audit"  = { guardrailDeny = [ "write" "remove" "wstat" ]; };
      };
    };
    providers."litho-jv.roads" = {
      allowedPermCeiling = [ "walk" "read" "write" "create" "stat" "lease_read" ];
      defaultRoles = [ "viewer" ];
    };
    memberships.engineer = [ "local:1001" "local:1002" ];
  };
}
```

```mermaid
flowchart LR
    NIX["/cfg/r9/rbac.nix<br/>Roles · Guardrails · Ceilings"]
    DOM["domctl rbac (da01)<br/>rnix/rowan CST mutator<br/>Kahn DAG fold → signed R9RBAC01"]
    PUSH["QTLEASED Fleet Push<br/>/n/dom/lab.r9/rbac.policy<br/>Tlease_revoke on policy_seq bump"]
    subgraph ENF["O(1) Bitmask Enforcement (Zero Reconnect)"]
        direction TB
        E1["port/src/exportfs.rs (9P2000.aead)"]
        E2["fossil/ &amp; fossilsrv (storage subtrees)"]
        E3["upas (/mail/fs) &amp; chat-rs (/mnt/chat)"]
    end
    NIX --> DOM --> PUSH --> ENF
```

---

### 3. `roads` Federation Arbitrating Two Mesh Domains (`R9-ROADS-01`)

Instead of $O(N^2)$ bilateral CA peering, independent mesh domains trust a polycentric **`roads` arbitrator** (`arb01` running `roadssrv`, either single-operator or RFC 9591 FROST $k$-of-$n$ co-signed). `roads` issues **flat 152-byte leaf `MeshCert`s** (`PENDING_POP` anti-squatting → `ACTIVE`) and signed Roaring CRLs (`revoked.roar`). Each receiving domain stays fully sovereign: federated principals map into the upper UID partition (`>= 0x8000_0000`) bounded by `allowedPermCeiling`, while unregistered peers fall back to Tier-0 `ANON_UID` (`0xFFFF_FFFF`).

```mermaid
flowchart TB
    subgraph ARB["roads Arbitrator — litho-jv.roads (arb01 / roadssrv)"]
        FROST["RFC 9591 FROST k-of-n Co-Signer<br/>PENDING_POP → ACTIVE · Flat Leaf Invariant"]
        RCRL["Signed revoked.roar CRL<br/>O(1) serial revocation"]
    end

    subgraph DOMB["Domain B — partner.r9 (da02)"]
        ALICE["alice@partner.r9<br/>Holds 152B roads leaf MeshCert<br/>(500B EnrollBundle)"]
    end

    subgraph DOMA["Domain A — lab.r9 (da01)"]
        FACT["factotum (lab.r9)<br/>Verifies arb01 Ed25519 sig<br/>+ O(1) revoked.roar CRL"]
        RBAC["r9-rbac Sovereign Policy<br/>UID → 0x8000_0000+ (no collision)<br/>Clamped by allowedPermCeiling<br/>Unregistered → Tier-0 ANON_UID"]
        FOS2["fossil01.lab.r9<br/>/n/shared/jv: scoped allow<br/>/usr/larry: Eperm isolated"]
        FACT --> RBAC --> FOS2
    end

    ALICE -- "1. Enroll + PoP claim" --> FROST
    FROST -- "2. Co-signed flat MeshCert" --> ALICE
    RCRL -. "3. CRL sync (zero Domain A↔B CA peering)" .-> FACT
    ALICE -- "4. 1-RTT Noise_IKpsk2 + MeshCert" --> FACT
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
| **v3.1** | `-smp 2` SMP, Roaring/TPHT pools, `9P2000.aead` mesh, stack-safe notes & `riscv64` | **Nearly complete** (Phases 5 & 7 done; Phase 6 through `06-12`, `06-13`/`06-14` left) |
| **v3.2** | Compressed-RAM swap & 2 MiB blocks (Phase 17), `libstd_r9` + ELF64 (Phase 9), >2-CPU SMP (Phase 8) | **2 of 3 complete** (Phases 9 & 17 done; Phase 8 `WINDOWS.md` re-homed & `#49` closed) |
| **v3.3** | Track P Harvey userland port (devices → base CLI → `rio`/`acme`/`sam`/`upas`/`ramfs`/`paqfs`) | **In progress** (Phase 10 `#c..#p` done; Phase 11 active; Phase 12 cores landed) |
| **v3.4** | BLAKE3 Venti + Fossil + permission suites & `#G` VirtIO-GPU Venus / `r9-gpui` | **Core landed** (`venti`/`fossil`/`fossilsrv`/`ventisrv`/PT Suites 1–3 & 5; `devgpu`/`devdraw`/`r9-venus`/`r9-gpui`) |
| **v4.0** | Native `rustc`/`rust-lld`/APEX+Clang self-hosting & Harvey retirement | **Started** (`vendor/apex/` + `r9-elfcheck` landed; Phases 15–16) |
| **Parallel** | **Track M** (`r9term` Android + QR), **Track R** (RBAC + `roads` FROST), **Track A** (ADR-008 migration, `r9sl`, `audiomux`, `r9-infer`) | **Track R complete; Track M & Track A cores landed on `main`** |

### Phase Breakdown

- [x] **Phases 1–5:** Cross-build harness, golden `drawterm`→`rio` gate, `crypto/` & `ds/` foundations, `9P2000.aead` wire baseline, `-smp 2` on `x86_64` & `aarch64`, seqlock-slab `FidTable`, Roaring SIMD page pools, TPHT page cache
- [x] **Phase 17:** Clock-sweep page cache, `kproc` pager, zero-IPI epoch LZ4/CRC32C swap (`#c/swap`), 2 MiB block class
- [x] **Phase 9 (`libstd_r9`):** Native Rust `std` overlay, static ELF64 loader (`STD-K06`), `std::os::{fd,r9}`, `r9-9p`, **29/29** std/upstream suite binaries on `x86_64` & `aarch64`
- [x] **Phase 7:** Stack-safe note delivery (`PROC-04` on `x86_64` & `aarch64`), `riscv64` `port::rfork` + SMP sync, and QEMU `riscv64` `virt` boot smoke (`RV-01`, `RV-02`)
- [ ] **Phase 6 — Distributed `9P2000.aead` Mesh & Service Discovery:**
  - [x] `06-01`–`06-07`: Rust `factotum` (`x86_64`/`aarch64`), multi-lane wire, `Noise_IKpsk2`, 152B `MeshCert`, Roaring CRLs, `domctl`, `exportfs`, TCP/mesh `devmnt`, legacy bounce gateway + `RFNOLEGACY` (`USER-05`, `DIST-07`, `DIST-13`, `DIST-14`)
  - [ ] `06-08`: Two-VM & three-VM mesh gates (`socket_vmnet`, QEMU `stream`, CRL, live re-key, `vde` chain & star green on aarch64 HVF/TCG; x86_64 CI leg pending)
  - [x] `06-09`–`06-11`: `Tcompound`, bidirectional `Tstream` + O(1) `LaneScheduler`, `Treclaim`, geometric TPHT spine, 64B `LeaseRecord`, `EXT_QID_VOLATILITY`, concurrent `#m` exporter, `NCONV=64`, per-RPC soft-mount union coordinator, `#M` ring bypass over 5-arg `segattach`, live transport rebind (**Owner Stop 2 cleared**, `DIST-01`–`DIST-06`, `DIST-08`, `DIST-12`)
  - [x] `06-12`: Multicast RX (`netif`/`devether`/`devip` v4+v6), `devip` background poll `kproc`, link-change IRQ, IPv6 SLAAC, `meshscale=`, `factotum` `MeshBeaconV1` sign/verify RPC
  - [ ] `06-13`: Signed 208B `MeshBeaconV1` discovery daemons (`examples/{beacon,discover}`, 30s/330s lifecycle)
  - [ ] `06-14`: `BulkPage` zero-copy sealed-frame demand pager (`ds/src/aead_pager.rs`, `{x86_64,aarch64}/src/aead_fault.rs`)
- [ ] **Phase 8 — SMP Scale-Out & Deferred Verification:** Live `.planning/WINDOWS.md` re-homed (`#49` closed; `#66`/`#70` triaged in `08-WINDOWS-TRIAGE.md`); `#c/sysstat` accounting (`SMP-14`), `#70`, `#66`, 8-way soak (`SMP-10`), and full HVF series (`SMP-05`) remaining
- [ ] **Phase 10 (Stage P1 — Kernel Devices):** `#c`, `#d`, `#e`, `#s`, `#|`, `#p` Harvey parity + `10-PARITY-INVENTORY.md` landed; `#I` (`devip*`) parity closing
- [ ] **Phase 11 (Stage P2 — Base CLI):** In progress (`echo`, `ls`, `bind`, `rc` lexer/expansion landed on `plan-11-base-cli`; `cat`, `mount`, final `rc` swap remaining)
- [ ] **Phase 12 (Stage P3 — Complex Userland):** Pure-Rust cores landed on `main` (`rio`, `acme`, `sam`, `upas`, `chat-rs`, `ramfs`, `paqfs`, `coreutils`, `r9-rebuild`, `inst` + `12-HARVEY-INVENTORY.md`); manifest swaps after Phase 11 (`6c`/`6a`/`6l` + APE kept as bootstrap binaries)
- [ ] **Phase 13 — Storage Engine & Cluster Permission Suites:**
  - [x] `13-01`–`13-08`: Modern `virtio-blk` + `#S`, BLAKE3 `venti/` + `fossil/` (with `r9-rbac`), `ventisrv`/`fossilsrv` daemons, and `tools/perm-suites/` (PT Suites 1, 2, 3, and 5 with native `upas`/`fossil`/`chat-rs` RBAC)
  - [ ] `13-09`: Manual 300 TiB scale harness (`boot-r9-venti-scale-x64`, D-35 manual-only) & live 12-node minimega cluster run
- [ ] **Phase 14 — Graphics:** Safe `devgpu` (`#G`), `devdraw` (`#i` host-blit), `r9-draw`, `r9-venus`, `notify-r9`, and `r9-gpui` (with `rio`/`acme`/`inst`/`chat-rs` frontends) landed; live PCI/VirtIO-GPU wiring & QEMU triangle gate (`GFX-05`) remaining
- [ ] **Phases 15–16 — Self-Hosting & Harvey Retirement:** `vendor/apex/` (Clang+`ld.lld` `libapex.a`, x86_64/aarch64 syscall stubs, C & C++ static ELF64 smoke) and `tools/r9-toolchain/` (`r9-elfcheck`) landed; native `rustc`/`rust-lld` self-hosting and read-only Harvey archival remaining

### Parallel Tracks (Decoupled from Core Kernel Waves)

- [x] **Track R — Sovereign RBAC / Stacked ACLs & `roads` Federation:** Complete on `main` — `r9-rbac`, `domctl rbac` lossless CST mutator, `r9-roads`, `roadssrv` RFC 9591 FROST $k$-of-$n$ co-signer + `/mnt/roads` 9P VFS, plus live `R9RBAC01` enforcement wired across `fossil/`, `fossilsrv`, `upas`, `chat-rs`, and `port/src/exportfs.rs` (`docs/r9-rbac-*.md`, `docs/r9-roads-*.md`, `docs/r9-roadssrv-*.md`)
- [ ] **Track M — Mobile Terminal (`r9term`) & Mesh Enrollment:** `crypto::cert::verify_chain`, `domctl invite` (`--qr-utf8` & `r9-draw` `--qr-draw`), `enrollsrv`, `cpusrv`, and `tools/r9term/` (`r9term-{proto,draw,vfs,android-ffi}`, `android-app/` Kotlin/Compose + `wgpu` presenter + `tools/r9term/flake.nix` Android NDK env) landed on `main`; sealed `cpusrv`↔`r9term` `#|` mux remaining (`docs/r9term-*.md`, `docs/cert-verify-chain-design.md`, `docs/domctl-qr-invite-design.md`, `docs/enrollsrv-claim-responder-design.md`, `docs/cpusrv-r9cpu-daemon-design.md`)
- [ ] **Track A — ADR-008 Live Migration, `r9SL` Virtualization, Network Audio, `r9-infer` & Nix Parity:** `port/src/{migration_wire,proc_mig,reclaim_batch,devvm,devaudio}.rs`, `devgpu` freeze/`R9VENUS1` replay, `devvm` dirty/quiesce, `examples/{migd,migctl,r9sl,audiomux,r9-infer}/`, `tools/r9-waybridge/`, and `tools/nixcfg-parity/` (`nix/modules/r9-node-options.nix` bit-exact host/Rust JSON parity) landed on `main`; Phase M.1 (`devvirtioport`/`r9-cc`), M.3 arch MMU hooks, and M.8 end-to-end cluster harness remaining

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
