# Kernel, SMP, and memory

> **Status:** Current implementation; verification boundaries noted below.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** Boot and CPU startup, scheduling and process lifetime, image mappings, frame allocation, demand paging, page-cache reclaim, anonymous swap, 2 MiB shared-segment blocks, and NUMA placement on the active `aarch64` and `x86_64` ports. Namespace mechanics are covered in [Architecture overview](overview.md); data-structure internals are in [Data structures](data-structures.md).

The kernel splits architecture mechanisms from shared policy. `aarch64/src` and `x86_64/src` own trap frames, page-table entries, process roots and fault handlers. `port/src` owns the scheduler queues, image table, frame pools, page cache, swap engine and NUMA representation. `ds/src` supplies the tables and codecs beneath them. This separation is also the verification boundary: host tests can exercise the portable state machines and architecture mocks, but only a named guest or board run establishes behavior on a live MMU and interrupt controller.

## Boot and initialization

### Early entry and memory ownership

On `aarch64`, `l.S` drops to EL1 where necessary, clears BSS and early tables, and builds identity and higher-half mappings in `init_vm`. The identity window keeps instruction fetch alive while the MMU is enabled; execution then branches to the higher half and calls `main9`. On QEMU `virt`, the DTB is at physical address `0x40000000`; `main9` validates its initrd range against RAM, reserves it, and maps it read-only for `devroot`. Secondary entries use separate boot stacks and the MMU state published by the primary.

On `x86_64`, `l.S` preserves Multiboot2 facts and the first module before early memory is cleared, establishes long mode and calls Rust. The shared kernel half, including direct map and MMIO aliases, is present in every process root. ACPI MADT supplies processor startup information; the boot CPU installs its own descriptor tables, TSS, syscall entry and local APIC before starting APs.

Both ports seed the portable `PageAlloc` from usable RAM minus reserved ranges. `port/src/devroot.rs` validates and mounts the PAQFS image. `port/src/image.rs` and `port/src/elf.rs` later turn a static executable into the common image table; `port/src/palloc.rs` owns the frames beneath page tables, user pages and the kernel heap.

### First process and secondaries

CPU 0 constructs and claims the first process before starting other CPUs. That ordering prevents a secondary scheduler from stealing the process while it is between Ready and Running. `aarch64` starts secondaries with PSCI `CPU_ON`; `x86_64` uses INIT/SIPI through `x86_64/src/ap_trampoline.S`.

The shared boot chain is:

1. `devroot` supplies the initial root and `/boot/boot` (or the non-chain `/init` on arm64 and `/amd64/init` on amd64).
2. `sys/src/libstd_r9/examples/boot` binds `#c`, `#e`, and `#s`, serves `/rootfs.img` through `paqfs`, mounts it at `/root`, binds that tree after `/` and over `/tmp`, attempts time and swap setup, starts ramfs, and execs `/<cputype>/init` unless `#e/init` overrides it.
3. `init` establishes `/lib/namespace`, runs `cpurc` on a CPU server and restarts `/bin/rc` as needed.
4. The background pager starts after the first process is claimed. `port/src/kproc.rs` supplies the common kernel-process and block/wake hook registry used by the pager and other workers.

## SMP coordination

### Per-CPU hooks and run queues

`port/src/smp.rs` defines the `SmpArch` vtable registered once during single-CPU early boot. It supplies current CPU id, online count, IRQ save/restore, reschedule and shootdown IPIs, local TLB flushes, ticks, cycles, and block preparation. `MAX_CPUS` is 64. `aarch64` uses `TPIDR_EL1` for per-CPU state; `x86_64` uses `%gs:0` for the current `Mach`.

`port/src/sched.rs` keeps one cache-line-aligned FIFO run queue per CPU:

- a CPU pops its own queue's front;
- a thief uses `try_lock` and pops a neighbor's back, never holding two run-queue locks and never waiting for a contended victim;
- an empty scan publishes the CPU in `idle_mask` and rechecks, while enqueue reports an idle CPU for a reschedule IPI;
- the architecture's `pick_next` also checks that the candidate is Ready and no other CPU owns its kernel stack.

```mermaid
flowchart LR
    Q0["CPU 0 queue<br/>front → oldest local work"] -->|local pop| RUN0["Running on CPU 0"]
    Q1["CPU 1 queue"] -->|empty| STEAL["try_lock CPU 0<br/>pop back, do not wait"]
    STEAL --> RUN1["Running on CPU 1"]
    RUN0 -->|preempt, swtch| PARK["Park context on process kstack"]
    PARK --> SCHED["Scheduler stack<br/>release on_cpu, then Ready + enqueue"]
    SCHED --> Q0
    RUN1 -->|wake or steal| Q1
```

The scheduler-stack handoff is load-bearing. A preempted process is not published Ready while another CPU could still enter its old kernel stack. `release_left_proc` clears `on_cpu` only after the owning CPU has switched away. Exit uses the same rule: final slot and root/stack reclamation runs on the scheduler stack, not on the stack being freed.

### Lock ranks, blocking, and TLB epochs

Ranked locks are acquired only in strictly increasing order. The central sequence in `port/src/smp.rs` is `PageCache(20) < VmShared(30) < FidShard(40) < ProcTable(50) < SwapStore(55) < SwapIndex(56) < PageOut(57) < RunQueue(60) < KernelVm(65) < PageAlloc(70) < HeapAlloc(80)`. IRQ and block locks follow at ranks 90 and above. Debug and gate builds check the rank stack and include a watchdog that names a stuck CPU, lock and owner; release builds omit that machinery.

A waiter registers before parking. A waker publishes `wake_pending` under `ProcTable`, so a wake between registration and the Blocked transition is consumed rather than lost. Subsystems with their own condition lock call `prepare_block` before publishing the waiter.

Two TLB mechanisms have distinct purposes:

- `request_shootdown(target_va)` is the eager path for explicit unmaps. It sends IPIs and waits for every remote online CPU to acknowledge. Spin loops and lock waits call `poll_shootdown_if_pending`, allowing IRQ-masked contenders to service requests instead of deadlocking.
- `request_epoch()` flushes the local TLB, advances `SHOOTDOWN_SEQ` and `FULL_FLUSH_SEQ`, and returns without IPIs. Remote CPUs acknowledge after a root reload or at a timer tick/lock poll. `epoch_passed(seq)` gates reuse of frames cleared before the epoch. A fixed 512-entry quarantine in `port/src/pageout.rs` holds those frames until the epoch passes; the pager and CPU 0's tick drain it.

## Process and address-space lifecycle

`ProcState` is `Ready`, `Running`, `Blocked`, or `Moribund`. Construction allocates a process-table slot, kernel stack, root table and initial groups. `rfork` selects sharing or copying of memory, namespace, environment, descriptor, note and rendezvous groups. Exec replaces the image while retaining allowed attached segments and releasing `SG_CEXEC` segments and overlapping ones. Exit posts the wait record, unmaps user state and becomes Moribund; the scheduler reaps the slot after leaving its stack.

```mermaid
stateDiagram-v2
    [*] --> Ready: construct / wake
    Ready --> Running: pick_next, stack free
    Running --> Ready: preempt, release on scheduler stack
    Running --> Blocked: register waiter and swtch
    Blocked --> Ready: wake_pending + enqueue
    Running --> Moribund: exits / fatal fault / kill
    Moribund --> [*]: reap on scheduler stack<br/>slot, pid, root and kstack released
```

Ordinary profiles reserve 512 process slots; `dev_churn` reserves 2,048. Each kernel-stack slot occupies 48 KiB including a 4 KiB guard, leaving 44 KiB usable. Parent references carry both slot and pid, preventing a reused slot from being mistaken for the old parent. `RFMEM` families share data/bss and move the break together; `RFSTACK` additionally shares the spawner's stack pages while Tos remains private. A `shared` attached segment has one page map shared by all holders, rather than a copy per fork.

The common image table in `port/src/image.rs` holds at most 16 loadable segments and an entry. It classifies each page as executable, read-only data, writable file-backed data, or zero fill; computes cache keys and private ranges; and checks user-buffer reach. `port/src/elf.rs` accepts static little-endian ELF64 `ET_EXEC` for the current machine, with at most 64 program headers and 16 loads. It rejects `ET_DYN`, `PT_INTERP`, `PT_DYNAMIC`, `PT_TLS`, writable-executable loads, overlapping or inconsistent loads, and entries outside executable segments. Plan 9 `a.out` compatibility feeds the same table.

## Demand paging and page-cache reclaim

### Fault sources and initial mappings

Read-only image pages fault in on both architectures. On `aarch64`, writable image pages and the initial heap are mapped eagerly, with one stack seed page below Tos; on `x86_64`, writable image data and zero fill also demand-page, and 64 user stack pages are seeded so argv and pointer arrays can span pages. Demand-zero pages cover bss, stack, Tos and attached segments. Read-only attached pages remain read-only on a write and kill the writer; a kernel write through a syscall buffer is refused.

The page cache stores only re-readable pages: shared text/read-only pages and untouched initialized data. A write to untouched data removes it from the cache. Anonymous dirty memory goes through swap instead. Reverse mappings (`rmap`) are registered before a cached frame can be evicted, and the process mapping record is published last. An rmap entry without a live record means installation or teardown is in progress, so the evictor skips the frame rather than guessing it is unmapped.

### Frame pools and high-water refill

`port/src/palloc.rs` tracks `dirty` (free but unzeroed), `clean` (zeroed and ready), and `active` (handed out) frame sets. `Evictable = Dirty \ (Pinned ∪ Active)`. Pin counts are atomic per frame and do not require `PAGE_ALLOC` for increment, decrement or query. Dirty frames are zeroed outside that lock, and eviction is also called after dropping it, preserving the rank order through `PageCache`, `ProcTable`, and back into `PageAlloc`.

The clean target is 15% of managed frames, capped at 16,384 frames (64 MiB). Low water is 5%, clamped to 16..4,096 frames. A block of 512 frames counts as 512 in all watermarks. `palloc_max_frames=<N>` caps managed memory for pressure gates; `palloc_high_first=1` selects high frames first to exercise addressing above 4 GiB.

### Clock eviction

The TPHT-backed cache is home-only so every entry has a 4-bit clock counter. Insert sets the counter to 7; a lookup touch sets 15; removal clears it. A block sweep names up to three coldest entries and ages every occupied entry by one. Reclaim proceeds in rounds:

1. unmapped pages from blocks whose coldest counter is below 8, with no architecture work or TLB flush;
2. mapped pages from those blocks through the architecture evictor;
3. any page, including young blocks.

The table is capped by `cache_cap_for(managed_frames)`, approximately one home block per 12 frames rounded down to a power of two. At the cap, a full block yields its coldest eligible unmapped, unpinned entry through `ReclaimHooks`; an entry that cannot be placed is not cached. This is clock-based reclamation, not a guarantee of working-set optimality.

## Anonymous swap

### Pass A, epoch, and Pass B

`port/src/pageout.rs` implements the shared engine; `{x86_64,aarch64}/src/swap_arch.rs` supplies page-table operations and fault integration. Eligible pages are private `Data`/`Bss`/`Stack`/`Tos`, RFMEM-shared `Data`/`Bss`, and `SharedSegment` pages.

```mermaid
sequenceDiagram
    participant A as pager kproc
    participant T as TLB + process table
    participant S as SwapIndex + store
    participant F as faulting process

    A->>A: Pass A: second chance, heavy tier first
    A->>T: mark evicting and retire leaves while keeping mapping_log
    A->>A: request_epoch()
    F->>T: first touch of evicting page?
    T-->>F: cancel Pass A and restore leaf
    A->>A: wait for epoch, recheck deficit
    A->>S: Pass B: compress, index, commit evicting → swapped
    A->>T: free old frame immediately
    F->>S: later fault: begin_page_in
    S-->>F: verified page restored and mapped
```

Pass A uses hardware `PTE_A` on x86_64 and software Access Flag faults on aarch64. It marks a 35-bit-banded `VpnSet`, clears leaves while retaining mapping records, and gives a faulting page a chance to cancel before commit. A batch whose deficit disappears takes nothing. A fault under pressure can self-reclaim up to 32 count-1 private pages before briefly waiting for the pager. Failure is explicit: `out of memory: zram full`, `out of memory: nothing to page`, or, for whole-block page-in, `out of memory: no 2 MiB block`.

The taker protocol closes the pin race. It marks every leaf as retiring but present, fences, and rereads pin counts. A pin found afterward restores the leaf. A pin increments its count then rereads its leaf; if the leaf is marked, it backs off and retries under the process-table barrier. This applies to background Pass A, inline reclaim, clean sweeps, commits and promotion.

### Swap tiers and integrity

| Tier | Current representation and use |
|---|---|
| Tier 0: inline fill | A repeated 32-bit pattern encoded in the handle, with no backing allocation. |
| Tier 1: zram | Raw LZ4 block plus 4-byte CRC32C of the uncompressed 4 KiB page, packed into 64 KiB arenas of 16 frames taken anywhere in RAM. Ten size classes run from 128 to 3,584 bytes. The largest compressed payload is 3,580 bytes plus the checksum. |
| Tier 2: authenticated block | Optional `R9SW` slots with per-boot HKDF-derived ChaCha20 and keyed-BLAKE3 keys. Slot id and monotonically increasing generation form the nonce; header and ciphertext are authenticated before decryption. `devsd::open_swap_device` supplies the production block backend. |

`zram=<size>` overrides machine-class defaults of 256 MiB up to 4 GiB RAM, 1 GiB through 32 GiB, and 4 GiB above that. At 90% of Tier-1 page capacity, new cold pages go directly to an attached Tier 2; existing Tier-1 units also spill in round-robin order. A failed remap leaves the old RAM unit in place. Detaching Tier 2 discards its index entries and stored data by design, trims live slots, and drops the per-boot keys.

`SwapIndex` maps `AnonKey` to `SwapEntry` in a frame-backed `GrowingTpht`, with non-evicting allocations. Private keys distinguish `private_space` and lazily allocated `shared_data_space`; shared segments use `SharedId`. Non-RFMEM forks alias swapped handles with reference counts, while RFMEM siblings can publish a restored resident frame for the others to map. Exit, exec, detach and `segfree` drain their spans to zero stored pages and arenas.

## 2 MiB shared-segment blocks

Large pages are built by allocation, not by hoping 512 4 KiB pages become contiguous. Each 2 MiB managed window has a 64-byte `SuperpageResidency` bitmap. An empty, complete, single-domain window can become a free block outside the 4 KiB pools; demotion returns those same frames to the 4 KiB class. `block_reserve=<n>` is informational and defaults to 64 blocks (128 MiB).

Adaptive promotion is specific to dense shared segments:

- fault thresholds are 64, 128, 256, 384 and 448 per window; a sparse window never pays for promotion;
- a `PromoFlight` excludes pager scans and waits for existing eviction to clear;
- every holder's leaves are cleared under `PROC_TABLE`, an epoch passes, resident and swapped 4 KiB pages are copied into a new block, and one 2 MiB record/leaf is installed per holder that had mappings;
- old frames and displaced table pages enter quarantine;
- if no block is free, the next threshold retries.

Whole-block swap writes 512 compressed units into one pinned 4 KiB handle-table frame and one `SwapEntry::HandleTable`. Page-in allocates a fresh block, verifies every unit, restores the record, and frees the handle table. With no block device and an incompressible block, the block is demoted in place so compressible 4 KiB pages can leave individually. A partial `segfree` or exec partition demotes a cut window; a whole-window free does not. A table-frame shortage fails demotion before freeing anything.

## NUMA placement

`port/src/numa.rs` represents domains, PFN ranges, CPU affinity and optional SLIT distances, with domain 0 as the fallback. `x86_64/src/platform/q35/acpi.rs` reads SRAT memory/processor affinity and optional SLIT; `aarch64/src/smp.rs` reads device-tree `numa-node-id` properties. Missing or malformed facts produce a single-domain topology rather than inferred APIC/MPIDR locality.

```mermaid
flowchart LR
    H["DomainHint from faulting CPU"] --> L{"Local domain has clean frame?"}
    L -->|yes| LOCAL["Allocate local 4 KiB frame or 2 MiB block"]
    L -->|no| REMOTE["Try remote domains<br/>SLIT order, then discovery order"]
    REMOTE --> OUT["No artificial OOM while remote memory exists"]
    LOCAL --> HOME["Free returns to origin domain's dirty pool"]
    OUT --> HOME
```

Clean and dirty pools are per-domain; active/managed sets, pins and block state remain global under `PAGE_ALLOC`. Allocation is local-first with remote fallback, and freeing always returns to the frame's origin domain. A 2 MiB block may form only when all 512 frames belong to one domain.

Fault-local placement applies only to out-of-place materialization. In-place sealed-page materialization keeps its staging frame and passes `DomainHint::NONE`. NIC-DMA/device-aware placement is not implemented. NUMA changes allocation preference, not correctness or wire negotiation.

## Evidence and verification boundaries

| Area | Implementation | Host evidence | QEMU aarch64 | QEMU x86_64 | minimega | Physical | Remaining work |
|---|---|---|---|---|---|---|---|
| Boot and SMP | **Current implementation** | **Host evidence:** scheduler, lock-rank and shootdown unit tests in `port/src` and arch crates | **QEMU evidence:** `boot-r9-smp-stress` is a documented gate; not rerun here | **QEMU evidence:** `boot-r9-smp-stress-x64` is a documented gate; not rerun here | Not established by this page | Not established by this page | Keep CPU bring-up and IPI behavior tied to named venues |
| Demand paging and reclaim | **Current implementation** | **Host evidence:** page-cache, frame-pool and arch mapping tests | **QEMU evidence:** `boot-r9-mem-pressure` is listed in the root README; not rerun here | **QEMU evidence:** `boot-r9-mem-pressure-x64` is listed; not rerun here | Not established by this page | Not established by this page | Preserve paqfs/launch-base venue distinctions recorded in `docs/r9-x64-gate-venues.md` |
| Swap and large pages | **Current implementation** | **Host evidence:** `cargo test -p port --test two_tier_swap` passed 7 tests in this run; additional arch swap tests exist | **QEMU evidence:** `boot-r9-swap` and `boot-r9-swap-tier2` are listed; not rerun here | **QEMU evidence:** `boot-r9-swap-x64` and `boot-r9-swap-tier2-x64` are listed; not rerun here | Not established by this page | Not established by this page | Do not treat host block models as power-cut or physical durability evidence |
| NUMA | **Current implementation** | **Host evidence:** `cargo test -p port --test numa_test` passed 7 tests in this run, covering two-domain allocation/free, high-water/pins/eviction, superpage boundaries, fault placement and fallback | No QEMU NUMA run claimed by this page | No QEMU NUMA run claimed by this page | Not established by this page | Not established by this page | NIC-DMA placement and multi-domain guest evidence remain separate |
| Sealed pager | **Current implementation** | **Host evidence:** `cargo test -p port --test aead_pager_test` passed 7 tests in this run | **QEMU evidence:** sealed pager selftests are part of current boot paths; not rerun here | **QEMU evidence:** same; not rerun here | Not established by this page | Not established by this page | Manifest recovery-provider installation and venue coverage remain explicit integration choices |

The commands above verify host behavior only. They do not establish physical NUMA topology, SMP timing, swap durability, or hardware correctness. For current venue caveats, see [x64 gate venues](../r9-x64-gate-venues.md); for the sealed pager's transport boundary, see [Data structures](data-structures.md).
