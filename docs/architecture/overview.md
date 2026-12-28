# Architecture overview

> **Status:** Current implementation; verification boundaries noted below.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** The active `aarch64` and `x86_64` kernel ports, their shared `port`/`ds`/`crypto` layers, native userland, boot chain, namespaces, and file-I/O path. `riscv64` is not an active kernel gate. Protocol wire details, hardware driver inventories, and minimega/physical validation are outside this page.

r9 is a bootable, network-oriented operating system, not a POSIX compatibility layer. Plan 9 namespaces, file-oriented devices, `rfork`, and 9P shape the boundary between programs and resources. The kernel is `no_std` Rust; native programs use upstream Rust `std` with an r9 overlay and run as static ELF64 files. The root [README](../../README.md) and [HowItWorks](../../HowItWorks.md) are the quick-start and implementation tour; this page is the map between them.

## System boundaries

The two active architecture crates own boot, traps, page tables, process context, and platform devices. Shared policy lives in `port`, reusable data structures in `ds`, and cryptographic primitives in `crypto`. Fossil and Venti are libraries used by user-space storage servers, not kernel filesystem implementations.

```mermaid
flowchart TB
    U["Native programs<br/>sys/src/libstd_r9/examples"]
    STD["Upstream std + r9 overlay<br/>sys/src/libstd_r9/overlay/files/std/src"]
    ARCH["Trap, syscall, VM, process, SMP<br/>aarch64/src and x86_64/src"]
    PORT["Shared kernel<br/>port/src"]
    DS["Data structures<br/>ds/src"]
    CRYPTO["Crypto lanes and primitives<br/>crypto/src"]
    SERVERS["User-space servers<br/>paqfs, ramfs, Fossil, Venti, exportfs"]
    HW["QEMU virt / q35 and supported boards"]

    U --> STD
    STD -->|"Plan 9 syscalls, static ELF64"| ARCH
    ARCH --> PORT
    PORT --> DS
    PORT --> CRYPTO
    PORT --> SERVERS
    ARCH --> HW
    SERVERS -->|"9P requests and replies"| PORT
```

The arrows show call and protocol direction, not evidence of a boot. The `std` overlay enters the same syscall and namespace machinery whether a resource is a kernel device, a PAQFS member, or a mounted 9P server.

| Boundary | Current responsibility |
|---|---|
| `aarch64/src`, `x86_64/src` | Early boot, exception frames and syscall ABI, MMU, demand-fault commit, process tables, scheduler entry, CPU startup, timers and platform drivers. |
| `port/src` | Namespace and channel operations, device implementations, run queues and SMP coordination, image loading, frame allocation, page cache, reclaim/swap, 9P client/server transport, sealed pager. |
| `ds/src` | TPHT, generational slabs, Roaring sets and `IdSet64`, `ClientSet`, wait queues, bulk/LZ4, sealed-page state, rate rings and GCRA. Most modules forbid unsafe code; the growing-TPHT pointer and SIMD boundaries are the exceptions. |
| `crypto/src` | Session/key handling, lane separation, ChaCha20, BLAKE3 and related primitives used by `9P2000.aead` and authenticated swap. |
| `sys/src/libstd_r9` | Custom targets, linker layouts, upstream-std overlay, examples and native test suites. There is no libc and no POSIX emulation. |
| `fossil/src`, `venti/src` | Storage formats, reachability and garbage collection used by user-space servers. |
| `xtask/src` | Kernel configuration, PAQFS/image assembly, native-std builds, host gates and symbolization. |

## From source to a running shell

### Image construction

`xtask/src/config.rs` turns the selected kernel TOML into platform and device cfgs. `xtask/src/image.rs` stages the image manifest, checks source provenance and member drift, and builds the PAQFS archive through `xtask/src/mkpaqfs.rs` and `tools/r9-mkpaqfs`. Tree-relative bootstrap inputs resolve through `xtask/src/bootstrap.rs` to `sys/bootstrap`; the retired external Harvey checkout is not required.

The resulting archive has two read-only views:

- `port/src/devroot.rs` walks it as the kernel's early root tree, allowing exec before a file server exists.
- `/rootfs.img` exposes the same bytes as a file that the user-space `paqfs` server reads. A member colliding with that synthesized name is rejected rather than silently shadowing one view.

### Architecture entry

| Stage | `aarch64` QEMU `virt` | `x86_64` QEMU `q35` |
|---|---|---|
| Loader contract | The cargo-built ELF is passed as `-kernel`, with a committed GICv2 or GICv3 DTB. QEMU enters at EL1 with `x0 = 0`; the DTB consumers use its fixed physical address `0x40000000`. | GRUB supplies Multiboot2 facts and the PAQFS module. `l.S` preserves the facts and module bytes before clearing early memory, then enters long mode and the higher half. |
| Early setup | `l.S` drops to EL1 as needed, clears BSS and early tables, builds identity and higher-half mappings in `init_vm`, enables the MMU/caches and calls `main9`. | `l.S` establishes paging and the initial stack. Rust consumes the stashed facts, builds shared kernel mappings and reads ACPI MADT for processors. |
| Memory discovery | `main9` installs CPU 0's `PerCpu` in `TPIDR_EL1`, parses the DTB and validates `/chosen/linux,initrd-start` and `linux,initrd-end` against RAM before seeding `PageAlloc`. | Multiboot2 memory ranges seed `PageAlloc`; ACPI supplies processor and NUMA-related facts where present. |
| First user process | `devroot` mounts the PAQFS image. A boot-chain profile walks `/boot/boot`; an ordinary non-chain exec profile starts `/init` on arm64 or `/amd64/init` on amd64. | Same shared `port` image and namespace path. |
| Secondary CPUs | CPU 0 claims the first process before starting secondaries through PSCI `CPU_ON`, avoiding a second CPU stealing the unclaimed first process. | The BSP claims the first process before INIT/SIPI startup through `x86_64/src/ap_trampoline.S`. |

The boot program in `sys/src/libstd_r9/examples/boot` then performs the shared user-space sequence:

1. Bind `#c`, `#e`, and `#s` at `/dev`, `/env`, and `/srv`.
2. Start `/boot/paqfs -iv /rootfs.img` on one end of a duplex pipe, post the other as `/srv/boot`, and mount it at `/root`.
3. Bind the mounted tree after `/` and over `/tmp`, set the clock if needed, and attempt to start swap. Time and swap failures are warnings; mount, bind, ramfs, and exec failures stop the boot.
4. Start a ramfs overlay at `/tmp` and exec `/<cputype>/init`, unless `#e/init` overrides the command. `init` establishes the environment and `/lib/namespace`, runs `cpurc` on a CPU server, and restarts `/bin/rc` when it exits.

A configured Fossil root uses `/boot/fossilsrv` in place of the PAQFS server. The launch-base path described in [HowItWorks](../../HowItWorks.md) can instead run `r9-rebuild install` or `boot-activate` and start the resident supervisor.

## Namespaces and devices

A process resolves a path from its slash or dot channel, or from a `#` device attachment. `port/src/namec.rs` performs that resolution once for both architectures. `port/src/pgrp.rs` holds the process group's mount table, keyed by channel identity `(dev, devno, qid.path)`, not by path text.

- `MBEFORE` inserts at the head of a union chain, `MAFTER` appends, and `MREPL` replaces it. The underlying directory remains unless the first mount replaces it.
- A failed component walk can fall through to another union member. Open and stat follow a final mount; a bind target must identify the original mount point.
- A 9P redirect clones the server fid with a zero-name `Twalk`, so closing the walked channel cannot clunk the mount table's fid.
- `rfork` shares namespace, environment, and descriptor groups by default. `RFNAMEG`, `RFENVG`, and `RFFDG` copy them; `RFCNAMEG`, `RFCENVG`, and `RFCFDG` create empty ones. Without `RFPROC`, the change affects only the caller.
- `port/src/fdgrp.rs` keeps descriptor slots installed while an operation runs outside the group lock. `op_ref`/`op_done` preserve the channel and shared offset across a blocking operation; a pipe pair is found and filled under one lock.

Common attach points include `#c` (console, clocks, swap and system state), `#e` (environment), `#p` (process control and notes), `#|` (pipes), `#d` (descriptor duplication), `#s` (posted services), `#I` (IP conversations), `#S` (block storage when configured), `#m` (mesh control), `#G` (GPU), `#i` (draw), `#A` (audio), `#V` (VM), and `#P` (VirtIO port when configured). An attach arm's existence does not prove that its hardware backend is present.

## A typical file operation

The following is the current mounted-file path for `std::fs::File::open` followed by a read. The base transport is `9P2000`; a mount may instead negotiate `9P2000.aead` or the local extended dialect. The namespace and channel operations are the same in each case.

```mermaid
sequenceDiagram
    participant P as Native process
    participant F as fd group
    participant N as namec + Pgrp
    participant M as devmnt
    participant S as 9P server

    P->>F: open(path, mode)
    F->>N: resolve path
    N->>N: walk slash/dot and union chain
    N->>M: Twalk component
    M->>S: tagged Twalk request
    S-->>M: Rwalk + qid
    N->>M: Topen mode
    M->>S: tagged Topen
    S-->>M: Ropen + qid/iounit
    F-->>P: descriptor installed
    P->>F: pread(fd, buffer, offset)
    F->>F: op_ref keeps chan installed
    F->>M: dev_read
    M->>S: Tread at offset (bounded chunks)
    S-->>M: Rread bytes or Rerror
    M-->>F: bytes and server words on error
    F->>F: op_done publishes shared offset
    F-->>P: byte count or io::Error
```

The default `msize` offer is 8,192 bytes, and `devmnt` caps an ordinary data RPC at `min(msize, PIPE_Q_CAP) - IOHDRSZ`, or **4,072 bytes** in that configuration. Larger reads and writes are chunked. `Mnt` multiplexes outstanding requests by tag: a writer token serializes frames, while a separate reader token covers the header and body and routes replies to their owners. Replies are size-bounded before body allocation and checked for the expected reply type or `Rerror`.

For a local PAQFS file, the path instead ends at `devroot::read_at`, with no RPC. For a mounted executable, eligible whole text or read-only pages can arrive as sealed `BulkPage` ciphertext and be materialized by the architecture fault handler; that is a separate path from ordinary `Tread` bytes and from anonymous swap.

## Evidence and status

| Area | Implementation | Host evidence | QEMU aarch64 | QEMU x86_64 | minimega | Physical | Remaining work |
|---|---|---|---|---|---|---|---|
| Boot, namespaces and file I/O | **Current implementation** in `aarch64/src`, `x86_64/src`, `port/src`, `sys/src/libstd_r9` | **Host evidence:** pure-core/thin-shell tests in `sys/src/libstd_r9/examples`, `xtask` tests, and `port` namespace/device tests | **QEMU evidence:** `nix run .#boot-r9-smoke` is the documented smoke venue; not rerun for this page | **QEMU evidence:** `nix run .#boot-r9-smoke-x64` is documented on `x86_64-linux`; not rerun for this page | Not established by this page | Not established by this page | Run the named venues when changing these paths; do not infer minimega or hardware correctness from standalone QEMU |
| Native std and static ELF | **Current implementation** | **Host evidence:** overlay lint and pure-core tests; guest behavior is separate | **QEMU evidence:** `boot-r9-std-a64` and `boot-r9-std-suite-a64` are documented gates | **QEMU evidence:** `boot-r9-std-x64` and `boot-r9-std-suite-x64` are documented gates | Not established by this page | Not established by this page | Keep test/evidence limits explicit; riscv64 remains outside the active kernel gates |
| Data structures and memory | **Current implementation** | **Host evidence:** `cargo test -p ds` passed 147 tests with 3 ignored; `cargo test -p port --lib` passed 674 tests with 2 ignored; selected `port` pager, NUMA and two-tier swap tests passed 21 tests in this documentation run | **QEMU evidence:** memory and SMP apps are listed in the root README; not rerun for this page | **QEMU evidence:** same; not rerun for this page | Not established by this page | Not established by this page | See [Kernel, SMP, and memory](kernel-and-memory.md) for gate-specific boundaries |

**Verification performed for this page:** source inspection of the files linked above, `cargo test -p ds`, `cargo test -p port --lib`, and `cargo test -p port --test numa_test --test aead_pager_test --test two_tier_swap`. No QEMU, minimega, or physical run was performed. The test commands are host evidence only.

Continue with [Kernel, SMP, and memory](kernel-and-memory.md), [Data structures](data-structures.md), and [Native Rust standard library](native-std.md). For venue commands and their current caveats, see the root [README](../../README.md) and [x64 gate venues](../r9-x64-gate-venues.md).
