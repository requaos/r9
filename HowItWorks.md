# How r9 Works

**Please update with any material code change!**

This document summarises the flow of each implementation as it currently stands.  We do this because r9 is a hobby project that is dipped in and out of, with months between dips.  In that context, it's really hard to remember how it works and why.  A document like this also serves as a useful introduction to the project.

## From source to a shell

The two active kernel ports are [aarch64](#aarch64) on QEMU virt and
[x86_64](#x86_64) on q35. Each owns its boot path, trap frame, MMU and
process state. [port](#port) supplies the shared kernel code: namespace,
devices, scheduling queues, page allocation, reclaim and 9P. `ds` supplies
the data structures and `crypto` the cryptographic primitives. Fossil and
Venti are storage libraries used by user-space servers.

The external Harvey tree has retired. Building the images no longer needs
a separate checkout, flake input or per-architecture tree environment
variables. `sys/bootstrap` still carries Plan 9 headers and six bootstrap
tools: `6a`, `6c`, `6l` for amd64 and `7a`, `7c`, `7l` for arm64. The
`tools/retire-check` manifest audit distinguishes those from native r9
programs. The ABI and file protocols remain compatibility contracts.

1. `xtask/src/config.rs` turns the selected kernel TOML into platform and
   device cfgs. Both `virtshell` and `q35cpu` select `exec` and `bootchain`.
   The image manifest separately decides what programs and files are present.
2. `xtask/src/image.rs` stages the manifest, checks provenance and member
   drift, and bakes a paqfs archive. Rust programs come from the r9 std build;
   workspace files come from the repository. Tree-relative inputs resolve
   through `xtask/src/bootstrap.rs` to `sys/bootstrap` on **both** architectures.
   The historical `harvey` source spelling in the parser denotes that layout.
   `xtask/src/mkpaqfs.rs` builds the native Rust writer `tools/r9-mkpaqfs`
   on demand unless `--mkpaqfs` explicitly selects another writer.
3. The kernel can walk the archive through `devroot` before a server runs.
   `/rootfs.img` is a second, read-only view of the same bytes; an archive
   member colliding with that name is rejected. In a boot-chain profile
   `exec_bootstrap` walks `/boot/boot`. Ordinary non-chain exec profiles
   start `/init` on arm64 or `/amd64/init` on amd64; a standalone churn
   profile has its own kernel driver.
4. The Rust `boot` program binds `#c`, `#e` and `#s` at `/dev`, `/env` and
   `/srv`. It starts `/boot/paqfs -iv /rootfs.img` on one end of a duplex
   pipe, posts the other as `/srv/boot` and mounts it at `/root`. It binds
   that tree after `/` and over `/tmp`, tries to set the time and start swap,
   then execs `/<cputype>/init` unless `#e/init` overrides the command.
   `init` sets up the environment and namespace from `/lib/namespace`, runs
   `cpurc` on a CPU server and restarts `/bin/rc` when it exits. See
   `sys/src/libstd_r9/examples/{boot,paqfs,init,rc}`.

`nix run .#boot-r9-smoke` exercises the arm64 shell path. `nix run .#boot-r9-desktop`
aliases the `r9-vm` launcher to `gates/nix/desktop-a64.nix` on `aarch64` (`virtdesktop`
release kernel) and `gates/nix/desktop-x64.nix` on `x86_64-linux` (`q35desktop` release
kernel), booting a Fossil root assembled from the shared `gates/nix/desktop.nix` module
and `xtask/manifests/{arm64,amd64}/desktop-base.toml` with store-delivered packages
(including native `rio`, `acme`, `sam`, `plumber`, `netmgr`), `r9-fonts`/`r9-nerd-fonts`/
`r9-wallpapers`, and resident-supervised `plumber`, `cpusrv`, and `crlsync` alongside
session-owned `rio`. The Venus GL/3D path on `virtio-gpu-gl-pci` is exercised by
`gates/nix/gfx05-a64.nix` (`nix run .#gfx05-a64`) and `gates/nix/gfx05-x64.nix`.
Most other `boot-r9-*` gates now boot a Fossil root from an r9 Nix configuration
through the launch base (`nix/launch/r9-vm.sh`, `gates/nix/*.nix`): the
bootstrap named in the boot string runs `r9-rebuild install` on a fresh root
(or `boot-activate` on a root that has a generation), and the resident
supervisor runs the configuration's hooks and units. `r9Image`
(`nix/launch/image.nix`) packs the base tree, signed package index, store
blobs and source trees into the root image.
`cargo xtask ureg-check` compares the two register layouts with the pinned
`sys/bootstrap/{arm64,amd64}/include/ureg.h` headers (35 and 26 fields).

### The launch base

A gate on the common base is an r9 Nix configuration under `gates/nix/` (a
node module and a venue). `nix/launch/plan.nix` composes the boot string, root
disk and QEMU arguments from the node and `nix/launch/venue.nix`;
`nix/launch/r9-vm.sh` runs `prelude.expect`, which spawns QEMU, records the
console, fails on a panic, `r9-system: FAIL` or timeout, and prints the boot
wall clock before handing over to the series' tail (`gates/<arch>/*.tail`).
`r9Image` builds the Fossil root from the configuration: the base tree,
`/cfg/r9/{configuration.nix,pkgs.idx,pkgs-store/}` and
`environment.sourceTrees`. At boot the bootstrap (`init=/rc/bin/r9-bootstrap`)
installs `gen-0001` when `/cfg/r9/current` is absent and execs `init`; the
launch base's `termrc`/`cpurc` start `r9-rebuild boot-activate`, the resident
supervisor at `/srv/r9-sup.ctl`. It binds the generation's `sw/<objtype>/bin`
before `/bin`, runs the three hook phases (`boot.preActivationCommands`,
`system.activationScripts.<name>` in name order, `boot.postBootCommands`), and
keeps units alive. A root with no `/cfg/r9` gets no bootstrap, so paqfs gates
stay unchanged. The activation, hooks and supervisor landed first; boot
unsealing, key genesis and the fleet agent are in `r9-rebuild`'s `nvram.rs`,
`bootstrap.rs` and `agent.rs`, followed by `r9Image`, the venue, `r9-vm` and
the prelude. At this baseline the flake has 61 `boot-r9-*` attrs, 38 on the
`r9-vm` base (including the desktop aliases and `boot-r9-x64`'s release app)
and 23 still on older scripts with the blockers/paqfs exceptions recorded in
`docs/r9-x64-gate-venues.md`; the older paqfs desktop path is retired. The
landing records are in `docs/launch-base/` and `docs/r9-x64-gate-venues.md`.

## aarch64

The crate is a platform tree: `src/platform/{mod.rs,virt/,raspi3b/,raspi4b/}`, dispatched on `--cfg platform="<name>"`, which xtask emits from the `[config] platform` key of the selected `aarch64/lib/config_<name>.toml`.  The raspi modules keep the miniuart/mailbox/GPIO drivers; `platform/virt/` carries the qemu `-M virt` target (PL011 console, GICv2 or GICv3 — dispatched on the DTB's compatible string, generic timer).  gic-version=2 is the TCG reference; gic-version=3 is what qemu 11.1.2's hvf accel requires (`--accel hvf` → xtask swaps in the gicv3 machine/DTB and `-cpu host`).

### Boot contract (qemu virt)

Virt boots the cargo-built **ELF** directly as `-kernel` (no objcopy/gzip flat-image step; `[dist] format = "elf"`), plus `-dtb aarch64/lib/virt-gicv2.dtb`.  On qemu 11.1.2 an ELF `-kernel` boot enters directly at EL1 and passes **x0 = 0** — no DTB pointer — so both DTB consumers substitute the fixed physical address `0x40000000` (where qemu loads the `-dtb` blob): `init_vm` pre-MMU (raw PA, with a putstr marker) and `main9` on the VA side.  Raspi still receives the DTB pointer in x0 from its boot stub.

The DTB is a committed pair: `aarch64/lib/virt-gicv2.dts` (reviewable source, regeneration procedure in its header) and `virt-gicv2.dtb` (the blob) — plus the matching `virt-gicv3.{dts,dtb}` pair for the gic-version=3 machine (hvf; also bootable under TCG, gated by the `virtexec3` profile).  Regenerate on qemu pin bumps: `qemu-system-aarch64 -M virt,gic-version=2 -cpu cortex-a72 -machine dumpdtb=<out>` — the `-cpu cortex-a72` is load-bearing, the default-cpu dump lacks `arm,armv8-timer` and the SMC64 psci IDs — then round-trip through `dtc` (dtb→dts→dtb) and commit both.  Qemu injects `/memory` and `/chosen` at `-dtb` load time, so the committed blob stays minimal.

### Early initialisation (Assembly)

Execution begins in `l.S` at the `start` label.  The entry runs on raspi (stub-loaded) and on qemu virt (ELF entry, directly at EL1) alike.

The primary saves the DTB pointer, drops to EL1 if necessary, sets up a
64 KiB boot stack at its physical address, clears BSS and the early tables,
and prints `.` through the early UART (PL011 at PA `0x09000000` on virt).
`init_vm` builds the mappings. An identity window lets the CPU keep fetching
instructions while `l.S` enables the MMU and caches and branches to the high
half. There it switches to the stack's virtual address and calls `main9`.
The secondary entry uses separate boot stacks and the published MMU state.

### Initialisation (Rust)

`main9` installs CPU 0's `PerCpu` pointer in `TPIDR_EL1` before installing
the vectors. It parses the DTB and validates `/chosen/linux,initrd-start`
and `linux,initrd-end` against RAM before seeding the page allocator. On
virt the generic loader places the image and the launcher patches the DTB;
the kernel reserves that range, maps it read-only at `KZERO + PA` and
walks the paqfs root. A bare kernel profile can boot without an archive;
`dev_exec` needs one. The console uses the DTB's `arm,pl011` registers.
The boot environment includes `cputype=arm64`, `nobootprompt=embed` and
`readparts=0`.

### Interrupts (virt)

The DTB describes the virt interrupt controller and MMIO ranges:

- **GIC** (`platform/virt/gic/`): `mod.rs` dispatches on the DTB — `arm,gic-v3` → `gicv3.rs`, else `gicv2.rs` (`arm,cortex-a15-gic` falling back to `arm,gic-400`) — behind one contract (`init`/`enable`/`ack`/`eoi`, spurious INTID 1023 acked but never EOI'd).  **v2**: GICD/GICC reg blocks mapped via `map_device_register`; `enable(intid, prio)` does the ISENABLER/IPRIORITYR read-modify-write and writes ITARGETSR (cpu0) for SPIs only; `ack()`/`eoi()` are GICC_IAR/GICC_EOIR.  **v3** (the hvf shape): the CPU interface is system registers (ICC_IAR1_EL1/ICC_EOIR1_EL1 ack/eoi, ICC_PMR_EL1 accept-all, ICC_IGRPEN1_EL1 enable) and SGIs/PPIs live in the per-CPU redistributor — found by matching GICR_TYPER affinities against MPIDR_EL1, woken first (qemu resets GICR_WAKER asleep; a sleeping redistributor silently drops every PPI — dead timer, dead console), all lines set Group-1 (GICD_IGROUPRn + GICR_IGROUPR0), distributor enabled ARE_NS|EnableGrp1NS (RWP-polled), SPIs routed to the boot CPU via GICD_IROUTERn.
- **Generic timer** (`platform/virt/timer.rs`): CNTP, PPI 14 → INTID 30.
  The timer uses `CNTFRQ_EL0` to arm a 1 kHz tick. CPU 0 advances the shared
  tick count; each CPU maintains its heartbeat. IRQ dispatch acknowledges
  the interrupt and sends EOI before a preemption can park the process.
  GICv2 dispatch masks the INTID but EOI needs the raw acknowledgement,
  including the source CPU bits of an SGI.
- **PL011 RX** (`platform/virt/pl011.rs`): INTID 33. With `dev_exec`, the
  handler fills the console ring under an IRQ spin lock. The tick also
  polls the FIFO and wakes waiting readers. Non-exec builds can echo
  directly to the UART. Virt keeps IRQs masked during setup; bare profiles
  can then unmask and idle in `wfi`.

### Trap frame and syscall dispatch

All 16 vectors use the same `Ureg` layout (`trap.S`, `trap.rs`): x0–x30,
`sp`, `pc`, `psr`, `type`. The ABI is **280 bytes**; the kernel subtracts
**288** to keep the stack aligned. An EL0 trap lands on the process's
`SP_EL1` stack and saves `SP_EL0` at offset 248. An EL1h trap stays on the
interrupted stack and records the pre-trap SP there. `ELR_EL1` and
`SPSR_EL1` go at 256 and 264; the vector index is at 272. Rust reads
`ESR_EL1` and `FAR_EL1` live. Returning to EL1 must not overwrite the user
SP. The restore tail recovers the kernel SP by adding 288, without using
an already restored user register as scratch.

Lower-EL aborts go to `fault.rs`; SVC (EC `0x15`) goes to `syscall.rs`.
The syscall number and result use x0; arguments occupy eight-byte slots
starting at user SP+8. Both ports use a 55-slot `DISPATCH` table. The table
includes process, namespace, fd, note, segment and 9P operations; not every
number has a handler. The kernel checks user ranges and makes the required
pages resident before touching them. The `usermem` pin guards keep frames
in use across operations that can sleep.

`#p/<pid>/note` is a file write, not a separate postnote syscall. `devproc`
also serves `status`, `args`, `ctl` and, with migration hooks, `dirty` and
`snap`. Delivery to the process returning to user mode uses the current
frame after dispatch, since a syscall or IRQ can switch processes. On arm64
`notes.rs` plans the writable stack window, including 256 bytes of preserve
space, the 280-byte register copy, chain, message and argument homes. The
kernel tracks the saved frame and validates the resume stack and PC. A
successful `NOTED` bypasses normal syscall result writeback: the restored
registers already contain the result.

### Debug panic config (dev_panic)

`--config virtpanic` is `config_virt.toml` plus `dev = ["panic"]`, which the generic xtask config mechanism emits as `--cfg dev_panic` (no schema change).  It is a **debug artifact, never a default or production configuration**.  The hook sits at the end of `main9`, after all init but *before* `trap::unmask_irq()`, so the panic log is deterministic (zero IRQ interleaving): it prints a start marker and executes `brk #0`, running the real sync trap path above — full register dump, `kernel halted`, clean `wfi` park.  `cargo xtask boot-test --arch aarch64 --config virtpanic` builds the image and asserts the ordered markers (banner → start marker → ≥30 register rows → halt marker) against a captured serial log.

### Virtual Memory

`pre_mmu/vminit.rs` builds the early mappings, including the DTB and the
kernel text starting at PA `0x40080000` on virt. The live allocator is the
portable `PageAlloc` (`port/src/palloc.rs`), seeded with RAM minus reserved
ranges. `pagealloc.rs` serializes reuse of a kernel alias for zeroing a
frame. Page-table walks use a non-evicting allocation path: taking the page
cache lock (20) under `KernelVm` (25) would invert the lock order.

`exec.rs` eagerly maps writable image pages and the initial heap, plus the
Tos page and one stack seed page below it. Read-only image pages and deeper
stack pages fault in. Executable copies require data-cache clean and
instruction-cache invalidation. `vm.rs` and `aead_fault.rs` use separate
`CTR_EL0` strides: `4 << DminLine` for `DC CVAU`, `4 << IminLine` for
`IC IVAU`, with `DSB ISH` between passes and `DSB ISH; ISB` at the end.

### The virtio-blk disks

`platform/virt/pci.rs`'s DTB walk goes on past the NIC: each virtio-blk disk it
meets (`1af4:1001` or `1af4:1042`) is printed, its INTA route decoded, and
bound — its BAR4 assigned in the DTB's 64-bit MMIO window a 64 KiB stride a
disk past the NIC's (the window's base), the memory decode off across the
move's two writes; the capabilities read over ECAM and held to the BAR; the
modern interface negotiated; the cache decided; five pages for the queue; the
driver ops published to `port`'s `devsd`; and one INTID a disk — the DTB's
route, 32 + SPI, so `3 + slot mod 4`: a later slot is not a higher number —
with the unit found from it in the handler.  `sd` in `lib/config_virtshell.toml`
carries the device in that profile, and a disk-less boot is legal.  The
transport and the device are described under [devsd](#devsd). The storage
gate on this architecture is `boot-r9-sd`.

## userland — a program with std

A Rust program using ordinary `std` runs on r9 as a static ELF64
(the native executable format; the loader still accepts Plan 9 `a.out`
binaries).  It is upstream `std` plus an overlay:

- **The targets** (`sys/src/libstd_r9/targets/{x86_64,aarch64}-unknown-r9.json`):
  `"os": "r9"` — a name rustc accepts and does not know — static, rust-lld,
  panic abort, no native thread-local storage, SSE on x86_64 and NEON on
  aarch64.
- **The overlay** (`sys/src/libstd_r9/overlay/files/std/src/{os,sys}/…`): the r9
  files are placed path-for-path over a copy of the pinned `library/`.
  `xtask/src/std_overlay.rs` patches backend selection, dependencies and
  upstream code such as thread lifecycle and rendezvous channels (each anchor is
  counted, so a toolchain that moved fails by name).  The backends speak
  Plan 9 syscalls directly (`pal/r9/raw.rs`: on x86_64 number in BP,
  arguments at SP+8, `SYSCALL`, result in AX; on aarch64 number in X0,
  arguments at SP+8, `SVC #0`, result in X0): dlmalloc over `brk` for
  the heap — and, for a layout of two mebibytes or more, whole pages of
  one shared segment (the allocator bullet below) — `errstr`
  interned for `io::Error`, `#c/urandom` for random
  bytes, key-based thread-locals with a table per thread, descriptors 0–2
  for the standard streams, the `[argc][argv…]` block for the arguments,
  and a socket as a conversation of the kernel's ip device (the network
  bullet below).
- **The files** (`sys/fs/r9.rs`): a `File` is a descriptor
  read and written by `pread` and `pwrite` at offset −1 (the stream) and
  moved by `seek`; `OpenOptions` keeps std's meanings against the
  kernel's open-or-create (`.create(true)` opens and creates only on
  not-found, `.truncate(true)` creates, `.create_new(true)` creates with
  OEXCL; an append handle seeks to the end before each write).
  `Metadata`, `FileType` and the permissions are the stat(5) record
  decoded in the overlay (41 fixed bytes, then four strings by a 16-bit
  length), and a directory is read by `pread` of whole records — a
  `DirEntry` carries its own.  `canonicalize` is an open, `fd2path(2)`
  and a lexical clean kept only when the cleaned name is the same file
  (the records' `dev` and `qid` equal), because `..` through a mount is
  the file server's; `getcwd` opens `.` and asks its name.  `IsTerminal`
  is an `fd2path` of `/dev/cons`. Rename and mode changes request `wstat`
  or `fwstat` and propagate refusals. Setting file times is unsupported.
  `/bin/fstest` uses ramfs mounted on `/tmp` for writable files.
- **Entry** (`pal/r9/rt.rs`): `_start` calls the C `main` generated by
  rustc and passes its result to `os::exit`, which encodes the exit status
  as a Plan 9 message. The linker scripts start the image at `0x10000`
  on aarch64 and `0x200000` on x86_64.
- **Threads** (`pal/r9/rt.rs`, `thread/r9.rs`; `RFSTACK`; the join and the
  exit, `pal/r9/family.rs`): a
  thread is a process the std forks with
  `rfork(RFPROC|RFMEM|RFNOWAIT|RFSTACK)` — the heap and the statics shared
  by physical page (the kernel moves every member's break together when
  one grows it), no wait record to the parent, and (r9's own flag) the
  spawning thread's stack pages shared too, so a `thread::scope`'s thread
  reads the frame that lent it what it borrowed.  Its stack is a `memory`
  segment the kernel places at the top of the heap's room, a read-only
  page below it as the guard; the fork copies both, and the spawner lets
  its own copies go.  The child does not return from the `rfork`: the
  kernel starts it on its own stack's top — the `rfork`'s second argument
  — at the entry the spawn named, with the packet in a register.  A join
  is that packet on the
  shared heap: the thread's last step says it is done, freeing the packet
  if nobody waits, and a join that finds the word takes no syscall.  Any
  other join asks the kernel: `waitstop` on the thread's
  `#p/<pid>/ctl` returns when the thread's process has exited, however it
  went, and the join is `Err` if the last step never came — previously
  the join was a rendezvous on the packet, which a thread dying
  without its last step never woke.  Thread-locals: a
  256-slot table per thread, found through the pointer in the top eight
  bytes of the thread's own Tos page (the kernel writes nothing there; two
  host tests pin it), the family's destructors in one list and run at a
  thread's exit.  A panicking thread dies alone, and its join answers
  `Err`.  A program's exit ends its threads, as every platform's does:
  the pids of the family's threads sit in one table of the memory the
  family shares (plain atomics, one slot per process the kernel's table
  holds, a count that lets a program with no thread take no syscall), and
  `std::process::exit` and the main thread's abort post `kill` to each
  and wait, bounded, until they are gone.  The gate's leg is
  `/bin/thrtest` (twenty-five checks, four of them a scoped thread
  writing and reading its spawner's frame); its twentieth is a
  detached thread descending past its guard: the kernel names its death by
  the pid the program printed, and the family goes on; the last five check
  a join answered for a panicked, a faulted and a killed
  thread, and a child's exit and its abort each ending a sleeping thread.
- **Sync** (`pal/r9/futex.rs`, `pal/r9/waiters.rs`): `std`'s
  mutexes, condition variables, `Once`, the channels and the thread parker
  are upstream's futex-shaped locks, compiled as they are over a futex of
  r9's own.  The kernel's `rendezvous(2)` is symmetric — of two callers
  on one tag the first sleeps and the second wakes it — so no tag is
  shared: every waiter sleeps on a tag only it uses (a counter's; the
  join's are heap addresses), and a waker finds its waiter in a queue
  keyed by the futex's address — plain memory under one spin lock
  (`Locked`, the floor's one unsafe thing), a FIFO of heap nodes a wake
  takes the first unpicked of.  A waiter queues before its last look at
  the futex and a waker changes the futex before it looks at the queue,
  both through the lock, so no wake is lost between them; a waker that
  arrives before its waiter's syscall parks on the tag, and the waiter
  wakes it.  A timed park cannot be rendezvous, which no note interrupts:
  the waiter sleeps its timeout and the waker posts it a note
  (`/proc/<pid>/note`), the floor's one handler answering "go on".  The
  futex reads no clock: `std` computes a timeout's remaining time from
  `Instant` and the futex sleeps it as one `sleep(2)`, as long as the
  kernel's tick rounds it (under **Time**, what a tick is worth).  The
  queue is compiled on the host too
  (`xtask/tests/futex_waiters.rs`): a node owns the rest of its queue, and
  a removal that did not put the rest back once left threads parked in
  the kernel with no node to wake them.  The gate's leg is
  `/bin/synctest` (twelve checks; the twelfth is a channel's timed
  receive, the three answers).
- **Time** (`sys/time/r9.rs`): `std::time` stands on the
  kernel's two clocks. `Instant::now` uses the processor counter (`RDTSC`
  on x86_64, `CNTVCT_EL0` on aarch64, both via `pal/r9/raw.rs`), scaled by the rate the kernel
  publishes in the Tos (`tos->cyclefreq`, read once into a `OnceLock`):
  no syscall, about 20–40 ns under KVM.  `SystemTime::now` is
  `#c/bintime`'s first eight bytes, nanoseconds since the epoch — the
  file opened, read once from its start and closed, three syscalls,
  about 5 µs — in the unix shape (seconds signed), so the day before the
  epoch is one time.  Each panics only when its clock is not there to be
  read: a published rate of 0, or a `#c/bintime` that will not open (a
  process out of its 32 descriptors).  The counter's rate is checked
  where it is used: the gate's leg is `/bin/timetest` (eleven checks) —
  the shortest of five 100 ms sleeps as each clock read it, monotonicity, the
  arithmetic, and a channel's `recv_timeout` and `park_timeout` — and,
  for the kernel's half of this work, `#c/bintime`'s three writes and
  what they refuse (eleven checks).  What
  a sleep is worth is the kernel's tick's, not the clocks': see **The
  wall clock** below for the two findings this work left the kernel.
- **Processes, the environment and pipes** (`process/r9.rs`,
  `env/r9.rs`, `pipe/r9.rs`): a child is a fork and an exec.
  `spawn` builds everything in the parent — the program's name and argv,
  the directory, the environment to write, the streams' descriptors — and
  a waiter thread forks the child (`rfork(RFPROC|RFFDG|RFNAMEG|RFENVG|RFNOTEG|RFREND)`
  through `pal/r9/rt.rs`): between the fork and the exec the child touches
  no lock and no heap, dup's its streams onto 0, 1 and 2, closes every
  other descriptor, sets its directory, writes its environment and execs.
  Whether the exec took comes back through a pipe whose write end the child
  holds close-on-exec — `open("#d/N", OWRITE|OCEXEC)`, the protocol of the
  donor's libthread `procexec`: the kernel's sweep closes it, so end of file
  is an exec that took and a byte names the step that failed with the
  kernel's `errstr`.  `await(2)` answers only the process that forked and
  every thread is a process, so the waiter thread is the one that awaits
  the child, and it puts the status in a slot the `Child` reads from any
  thread — exact for `try_wait`, and no record left for nobody.  A status
  is the exit message: empty is the code 0, a decimal the code,
  anything else a message, read back by `process/r9/waitmsg.rs` (compiled
  on the host too, `xtask/tests/process_waitmsg.rs`).  `Child::kill` writes
  the note `kill` to `/proc/<pid>/note`, and the child ends with that text
  as its exit message.  `std::env` is `/env`: a variable is a file, read
  whole and written by a create, in the environment group the fork copied.
  `io::pipe()` is `pipe(2)`: two 4 KiB queues.  A thread's stack is attached
  with `SG_CEXEC`, so an exec'ing child releases every thread's stack.
  The gate's leg is `/bin/proctest` (sixteen checks), run after the exit
  sweep.  A kill posted at once after the spawn is the child's end since the kernel
  fix: the exec resets its note machinery before its close-on-exec sweep
  (it stood after it, and dropped 23 of 40 such kills with the old image's
  notes), and one check posts twenty.  Two more answer what the owner asked of a child keeping
  descriptors 0, 1 and 2 alone: such a child spawns and awaits a child of
  its own, and a status's message reaches a file — each stream sent to
  one by the spawner, and the program run from rc with `> file`.  A
  kernel line per exec (`exec: releasing N attached segment(s)`) and
  what a spawn costs are the kernel findings of the process-spawn work.
- **The network** (`net/connection/r9.rs` and `net/hostname/r9.rs`):
  `std::net` works over the kernel's conversations (ip(3)),
  and a socket is one — `TcpStream`, `TcpListener` and `UdpSocket` each
  hold the descriptors of a conversation of the kernel's ip device,
  reached through the floors and nothing else.  `/net/<protocol>/clone`
  is used when the namespace has it, otherwise `#I0`. `clone` opened
  read-write makes a conversation, its descriptor is the ctl, and a read
  of the ctl is the conversation's number in decimal; a stream keeps the
  data file alone and opens the ctl by its number for the verbs it needs
  (`shutdown`, `ttl`).  A listener is `announce <port>` and `accept`
  opens `N/listen`, which hands back the new conversation's ctl; a
  connect is `connect <ip>!<port>`, the write answering when the
  handshake does — "connection refused" in the kind, "connection timed
  out" at the kernel's own 120 s; the last descriptor going closes the
  conversation, for TCP gracefully.  The kernel builds its TCP without
  Nagle's algorithm and without delayed acknowledgements, so `nodelay`
  is true and always was.  A UDP socket is announced in `headers` mode,
  each datagram carrying the kernel's 52-byte header (the ports
  big-endian, v4 mapped into 16 bytes); `connect` is the std's own — the
  destination in three atomics, published release and read acquire —
  `recv` is not answered another sender's datagram, and `send_to` goes
  wherever it is told.  What has no verb on the kernel is refused as
  `Unsupported` with the reason in the message, never accepted and never
  ignored: non-blocking (there is no mode and no poll), the timeouts (a
  TCP read answers a posted note with "interrupted", so a read timeout is
  buildable and is not built), a connect's deadline shorter than the
  kernel's, peek, linger on, the read half of a shutdown, a listener
  that takes v6 alone, broadcast and the multicast knobs.  No name is
  resolved: the kernel has no resolver, and a literal address never
  asks.  `std::net::hostname` — unstable upstream — reads `#c/sysname`
  and answers `r9` for a blank or unreadable name. The file starts empty.
  The gate's leg is
  `/bin/nettest` (fifteen checks), after the process leg, on a loopback
  venue the gate sets through `#I0` first.  This work found two defects in
  the kernel, each observed in a held guest before it was touched:
  devip's blocking loops registered smoltcp's
  one-shot waker after their last look, so a delivery on another CPU in
  between woke nobody (a TCP read slept on a FIN it had); and x86_64's
  net sweep was handed the tick count against a deadline in
  milliseconds, so it came ten times late.  Both were fixed in the kernel.
- **The allocator** (`alloc/r9.rs`): a layout of two
  mebibytes or more is whole pages of one segment of the `shared` class,
  `segattach(2)`'d with `SG_CEXEC` at a process's first allocation —
  before it has a thread, since the kernel shows an attached segment to
  the process that attaches it and to the forks made after it, and a
  thread is a fork. `ARENA_LEN` reserves **4 GiB minus one page**
  (`0xffff_f000`) of virtual space, backed on demand. The class is one
  page map for every holder: a
  thread shares the buffers as it shares the heap, and a fork made to
  exec copies none of them (`SG_CEXEC` releases the segment in the child
  at its exec, and the new image attaches its own).  A table of 1,024
  spans under the allocator's lock cuts the segment — taken at the tail
  or at the first free span that holds the size, grown over a free
  neighbour or the tail, cut with the pages cut off given back, a free
  joined to its neighbours and, at the end, to the tail — and a span's
  pages go back to the kernel by `segfree(2)` outside the lock, the span
  marked so that nothing takes it meanwhile.  The kernel hands the pages
  back zeroed, so `alloc_zeroed` has nothing to write unless the kernel
  would not take a span.  Everything else is dlmalloc over the break, as
  before, and the heap serves what the segment cannot: a layout aligned
  above the page, and the buffer past the table.  What it costs is
  measured, not argued: the break maps a growth eagerly and never gives
  a page back, and a fork copies the pages resident — a spawn with
  64 MiB of large buffers alive cost sixteen times one without
  (twelve under TCG) and now costs the same.  The gate's leg is
  `/bin/alloctest` (twelve checks), after the network leg; its readings
  of the kernel's frames are `#c/swap`'s `user` line, which counts every
  frame not free, a page-table page with its page.
- **Descriptors, the name space, the fork and `r9-9p`** (`os/fd`, `os/r9`,
  `examples/r9-9p`): `std::os::fd` provides upstream's
  `OwnedFd`, `BorrowedFd` and conversion traits over the kernel's
  descriptor numbers (a `dup` shares the open file's one offset, as
  Plan 9's does); `std::os::r9` exposes `bind`, `unmount`, `mount`
  (via a five-argument syscall wrapper), `rfork_self` (`RFPROC` stripped),
  `post_service` (the donor's `postfd`: `/srv/<name>`, 0600, `OCEXEC|ORCLOSE`,
  decimal digits alone), `OpenOptionsExt`/`PermissionsExt`, and
  `fork`/`wait`/`WaitMsg` — `fork` takes a closure `FnOnce() -> !`, and
  the child detaches its parent's shared allocator arena via
  `alloc::left_the_parent()` before any child code runs.  `os/fd` and
  `os/r9` are the overlay lint's two signature directories (`unsafe
  fn` declarations under `#![deny(unsafe_op_in_unsafe_fn)]`, no unsafe
  operations, no new floor module).  `examples/r9-9p` is a
  `#![forbid(unsafe_code)]` library beside `cmdlib` implementing the
  9P2000 message codecs, stat records, framing and a synchronous `serve`
  loop over `Handler`. `/bin/srvtest` mounts a Rust 9P server
  on `/mnt` and reading and writing 64 KiB each way through `std::fs`.
- **A port's shape** (2026-12-06): a
  userland tool is a pure core and a thin shell.  The core is
  `src/lib.rs` — ordinary `std` over the readers and writers it is
  handed, nothing of the process's own read there: no argument vector,
  stream, pid or control file, no syscall — with its unit tests beside
  it; the shell is `src/main.rs`, the program's own arguments and
  streams read and given to one `run(…) -> Result<ExitCode, _>`.  So the
  tests run where they are written, with the host's std, in
  milliseconds: `cargo xtask test-user` is a leg of `cargo xtask test`
  (`xtask/src/testuser.rs`), one `cargo test --lib` a listed core and
  one `cargo build --bin` a listed shell — the shell is not under the
  unit tests, and one that did not compile was first found by an image
  build.  `examples/cmdlib` is the first core, a library alone:
  `ArgParser` (`ARGBEGIN`, `ARGF`, `EARGF`), `tokenize`, `quote` and
  `quote_rc`. `examples/wc` preserves the reference tool's rules: the lead byte says
  how long a sequence is and those bytes are taken whether they spell a
  rune or not, so a sequence that spells none is one bad rune; a
  sequence the input ends inside is nothing; a space is `isspacerune`'s
  (Unicode 6.2.0's tables: two characters more than today's white
  space) — originally checked against Harvey's C compiled for the host over every
  scalar value, every lead byte and every byte pair, and 400,000 random
  inputs, with no difference.  Its pins are the host's; its legs in the
  std gate are the guest's, and since the shell returns the core's
  `ExitCode`, they are the entry's too.  A call r9 alone has — a raw
  syscall, a control file — stays in the shell or in a module of its own
  behind `cfg(target_os = "r9")`, handed to `run` the way the streams
  are.
- **`factotum`** (`examples/factotum`) follows the
  pure-core / thin-shell split.  The core (`src/lib.rs`, `#![forbid(unsafe_code)]`,
  local dependencies `r9-9p`, `r9-cmdlib`, `crypto` and `ds`) implements FIPS 46-3 DES,
  Plan 9's 7-byte-stride overlapping `encrypt`/`decrypt`, `passtokey`, `des56to64`,
  SHA-1/HMAC-SHA1, Plan 9 `enc64`, `mkcap`, the `libauthsrv` wire structs,
  `Nvrsafe`, `/net/cs` + `/lib/ndb/local` auth-server lookup, attribute lists,
  the keyring, `pass`, `p9sk1` (client/server/`speakfor`/`mkserverticket` fallback),
  `p9any` (v1 server + v1/v2 client), the `rpc`/`ctl` state machine, the
  canonical mesh identity vault/profile (`R9VAULT\0`, `key proto=mesh_id`),
  canonical segmented Noise and beacon signing/verification RPCs, and
  `FactotumFs<E: Env>` over `r9_9p::Handler`. The r9 shell (`src/main.rs`) holds the crate's single
  `unsafe` block (calling `std::os::r9::fork` while single-threaded): it opens
  `#¤/caphash`, creates a pipe and optionally posts `/srv/<svc>`. The
  daemon child requests `RFNAMEG | RFNOTEG | RFNOLEGACY` and serves 9P
  while retaining the service posting. The parent mounts the service so
  scripts can reach `/mnt/factotum/*`.
- **The build** (`cargo xtask std`): the overlay applied to
  `target/std-overlay/library`, `cargo rustc -Zbuild-std=std,panic_abort
  -Zbuild-std-features=compiler-builtins-mem` against it (the sources named
  by `__CARGO_TESTS_ONLY_SRC_ROOT`), the link layout `ld/<arch>-r9-user.ld`
  passed to the final crate only — `--bin <program>`: the arguments after
  `--` reach one target, and a port is a library and a binary. The kernel
  loads the linked ELF64 (`target/std/<arch>/<program>.elf`) directly.
  Cargo hands rustc `--cap-lints allow` for every crate `-Zbuild-std`
  rebuilds, so the build runs the xtask binary as `RUSTC_WRAPPER` and
  takes the cap off the `std` crate's command alone: the overlay's
  `#![forbid(unsafe_code)]` and std's own crate attributes are enforced
  (previously they were only declarations).  The SAFETY-comment
  rule — clippy's lint, which cannot reach there — is a `cargo xtask
  test` check over the overlay (`xtask/src/overlay_lints.rs`).
- **The image**: `source = "rust"` entries name guest artifacts. The
  assembler builds the requested programs and checks their source paths
  before staging. `replaces` records a replacement at an existing path;
  the comparison code distinguishes those from new members. See
  [From source to a shell](#from-source-to-a-shell) for the archive supply.

## userland — what the std needs from the kernel

The std backends depend on process-slot reuse, clock and segment syscalls,
the pager and the file-based network interface. The std and suite gates
exercise these through guest programs.

- **The exit sweep**.  A process table
  slot is used again.  Exit's last step — the root table and the kernel
  stack given back, the slot cleared — does not run on the stack being
  given back: it is deferred to the scheduler stack of the CPU that ran
  the exit (x86_64 `reap_moribund` → `reap` → `free_dead_slot`; aarch64
  the same, its stack's window unmapped first).  The reap record carries
  the slot and the pid, checked in every build, so a slot's next
  occupant is never swept for its predecessor; the mapping log and the
  page cache's reverse map are asserted empty at the reap
  (`PageCache::rmap_count_for`).  A child's parent is named by slot and
  pid (`ParentRef`), never a pointer, and an RFMEM family is read under
  an arm count (`FAMILY_ARMS`), not through member pointers.  Since
  2026-12-04 an arm and a join — a family member's fork or `segattach`,
  which read what an arm moves — exclude each other (`FAMILY_JOINS`, the
  two entries under the family registry's lock), and a family's break
  takes its test over every member's attached segments before it maps.
  x86_64's
  `kstack::free` zeroes a returned stack slot and releases it in every
  build.  aarch64 gives each table slot a fixed window of kernel VA for
  its stack (`aarch64/src/kstack.rs`: `MAX_PROCS` windows, mapped when
  the process is built, unmapped at the reap). Both ports reserve **48 KiB
  per kernel stack slot**, including a 4 KiB guard at the bottom (eleven
  mapped pages). The ordinary process limit is 512; `dev_churn` uses 2,048.
- **The wall clock**.  x86_64 reads the mc146818 RTC once, at
  boot, right after the timer (`x86_64/src/platform/q35/rtc.rs`: ports
  0x70/0x71, the update-in-progress waited out, the fields decoded as
  status register B declares them, the century register where it holds
  one and the 19xx/20xx rule where it does not) and anchors the epoch to
  the TSC: `nsec()` is the anchor plus the counter's nanoseconds.  The
  timer publishes the TSC rate it measured, and exec writes it into
  `tos->cyclefreq` (Tos offset 40).  `#c/bintime` (`port/src/devcons.rs`)
  is 24 bytes — nanoseconds, ticks, the tick rate — in the processor's
  native byte order (the donor's manual page alone says big-endian),
  whole numbers only, a read leaving the offset alone;
  the three writes of cons(3) are served:
  a set, a trim over a period, the clock's rate — the hostowner's, asked
  at the write-open and again at the write.  Behind both architectures'
  clocks is `port/src/tod.rs`: an anchor, the
  counter's rate and a trim, five atomics under a seqlock's version —
  read from anywhere without a lock, moved under one — so a reading is
  always one whole state.  A trim is exact nanoseconds of the fast
  clock, and one replaced before its period ends keeps the part of it
  already gone; a rate change keeps the reading and carries a trim on at
  its own slope; what is no command, a rate of zero or a time before
  the epoch is refused with the donor's `Ebadtimectl` (the donor passes
  a letter it does not know by in silence).  The rate the kernel's tick
  and `tos->cyclefreq` go by stays the timer module's.  Each
  architecture registers a clock hook and
  proves at boot that the file answers and advances.  aarch64's clock
  was already there (the PL031 RTC and the generic timer).  What the
  clocks are worth, measured against the host's clock when
  `std::time` was built on them: the nanosecond clock
  (`nsec()`, and so `Instant` and `SystemTime`) runs at the host's
  rate to within the measurement's half per cent, but stands a whole
  second behind it — the anchor takes the RTC's second without the
  fraction of it already gone, and in QEMU the emulated second's
  boundary is itself a little late (0.3–1.3 s behind, over fourteen
  boots). On the measured x86_64 guest with a 10 ms tick, `sleep(N)`
  wakes at a tick boundary, so it returns up to one tick early, and
  under KVM the TSC-deadline tick is re-armed from the handler's entry
  rather than from the last deadline, so each tick is longer by its
  own interrupt latency (ten ticks 101.1–101.5 ms; fifty took 504–507
  ms of the host's clock). These are historical measurements, not timing
  guarantees.
- **Attached segments**: `segattach`(30), `segdetach`(31) and
  `segfree`(32) on both architectures.  The
  syscall takes five arguments — `(attr, class, va, len, fd)` — with
  `len` the whole 64-bit slot. Individual classes can impose smaller
  limits: `devgpu::MAX_BLOB_BYTES` is 256 MiB. Anonymous classes take
  `fd = -1`; the ring, GPU and
  VM paths resolve a live segment from the supplied descriptor. The
  arithmetic — the classes `memory` and `shared`, `SG_RONLY` and
  `SG_CEXEC`, `va` rounded down and `va + len` rounded up, the overlap
  test, the hole search for `va` 0 from the stack segment's base
  downward, exec's division of the list — is `port/src/attach.rs`.  `Segments.attached` holds at most sixteen segments.
  A record in the mapping log names its own leaf (`Attached` or
  `AttachedReadOnly`), so the first touch, fork's copy arm and exec's
  re-map all map a read-only segment's page read-only without the list;
  anonymous pages start demand-zero, outside the image cache. Shared
  segment pages also participate in swap.
  A write to a present read-only attached page kills the writer by name
  ("write to a read-only segment"); a kernel write into one through a
  syscall buffer is refused.  `SG_RONLY` is the segment's, whole: a
  guarded stack is two adjacent segments, a one-page read-only one at
  the foot.  Fork shares a shared-class segment's resident records by
  frame and copies every other attached record.  **A shared-class
  segment is one object with one page map** (`sharedseg.rs` on
  each architecture; the donor's `Segment`): the attached list's entry
  carries a handle (`SharedId`: a slot and its generation), the slot
  holds a `ProcLog` from a page's offset to its frame, and a page appears
  at its first touch by whichever holder touches it — the fork costs the
  pages resident in the parent, never the segment's size (previously
  the fork materialised the whole segment, and on a 1 GiB guest a 2 GiB
  segment could not be forked).  The frame is counted in `SHARED_PAGES`
  (an ordered map): the segment one reference, each mapping
  one, every count taken or given under the `rfmem` lock with a look at
  the map; `segfree` frees its span for every holder (each leaf cleared
  under `PROC_TABLE`, one shootdown, then the references); a holder's
  detach, exec and exit give its handle back, and the last handle's
  release drains the map and prints what went back.  Exec releases the
  `SG_CEXEC` segments and
  those the new image meets, and carries the rest with their pages:
  their records come off the log and their leaves out of the table
  before the free, and go back after `install_image`.  `segdetach`
  releases a segment with its pages; `segfree` releases the frames of a
  span and the range fills with zeros at its next touch; `brk` refuses
  to grow into a segment. The length in `segfree` also uses the full slot.
- **The page cache's clock**: a victim is chosen by a clock over
  the table's home blocks, not by the FIFO queue the evictor walked until
  2026-12-01.  The Flattened TPHT's header carries sixteen 4-bit counters
  in its reserved word (`ds/src/tpht/flattened.rs`): an entry enters at 7,
  a lookup takes its slot to 15, a removal zeroes it, and a sweep of a
  block — one writer section — names its three coldest entries and ages
  every occupied slot by one.  `PageCache::reclaim` sweeps from a hand:
  the pages nobody maps first, from blocks whose coldest entry is below 8
  (a young block is left alone and not aged); then those blocks' mapped
  pages through the arch evictor; then anything.  A page nobody maps costs
  no arch work and no flush.  The table is home-only at every size, since
  a spilled entry would have no clock, and is capped at
  `cache_cap_for(managed_frames)` — one block per twelve frames, a power
  of two — so that it stops doubling at the load where its home slots
  hold every frame the machine has: a full block at the cap gives its
  coldest unmapped entry back through the `ReclaimHooks` each
  architecture registers (a pin's test and `deallocate_physpage`), and a
  page a block has no room for is not cached (`Full`), as when no frame
  could be had for a table.  A written data page leaves through a
  `pa -> key` index of untouched-data pages, where the queue's walk found
  it.  The arch evictors call `reclaim(.., target)` once per reclaim batch
  — taking up to `target` victims, each flushed and freed in turn — and
  `evict_one` is its one-victim form.
- **Swap at 4 KiB**: anonymous memory (private
  `Data`/`Bss`/`Stack`/`Tos`, RFMEM-shared `Data`/`Bss`, and `SharedSegment`
  pages) pages out to a compressed LZ4+CRC32C pool in RAM and comes back byte
  for byte on both x86_64 and aarch64. The portable pieces are:
  - `port/src/kproc.rs`: the general kernel-process
    primitive (`kproc_create` lifted out of `dev_churn` on both arches,
    printing `kproc: pager pid=2` at boot) and one block/wake/timed-sleep hook
    registry shared with `devpipe`.
  - `port/src/smp.rs`: zero-IPI generational TLB epochs
    (`request_epoch` bumps `SHOOTDOWN_SEQ` + `FULL_FLUSH_SEQ`, flushes locally,
    and returns without IPI; remote CPUs ack on CR3/`TTBR0_EL1` reload or on
    their timer tick/lock poll).  Explicit unmaps retain eager
    `request_shootdown` (which drains any pending local epoch before advancing
    its own ack).  Mapped clean page-cache frames reclaimed by the pager wait
    in a 512-slot pre-allocated `Quarantine` ring until `epoch_passed(seq)`
    and are drained by the pager and CPU 0's tick.
  - `port/src/swapindex.rs` + `port/src/swap.rs` + `ds/src/lz4.rs`: the lock
    ranks are `SwapStore = 55`, `SwapIndex = 56`,
    `PageOut = 57` (strictly between `ProcTable = 50` and `RunQueue = 60`).
    `SwapIndex` holds `SwapHandle` / RFMEM `Resident(pa)`
    entries in a `GrowingTpht` backed by non-evicting frames (`ArchFramesNoEvict`)
    with lock-free lookups, keyed by `AnonKey` (`SharedId` for shared segments;
    dual `SpaceId` on `Proc` — `private_space` for `Stack`/`Tos` and private
    heap, `shared_data_space` allocated lazily on first `rfork(RFMEM)`).
    `Lz4ZramPool` packs 4 KiB pages compressed by `ds::lz4` (safe Rust,
    ~1.8 GiB/s encode, ~1.7 GiB/s decode on host) plus a 4-byte hardware
    CRC32C trailer into 64 KiB (16-frame) arenas across 14 size classes (capped
    by `zram=<size>` or machine-class defaults). Scratch checkout polls
    `smp::poll_shootdown_if_pending` while retrying so a waiting CPU can
    still acknowledge a flush. `swap_blk.rs` provides an optional authenticated
    block tier with a per-boot key; `devsd::open_swap_device` supplies the disk
    implementation. The raw `BlockSwapDevice` hooks are a separate path.
  - `port/src/pageout.rs` + `{x86_64,aarch64}/src/swap_arch.rs` + `#c/swap` in
    `port/src/devcons.rs`: the background `pager` kproc
    runs Pass A (second-chance clock via hardware `PTE_A` on x86_64 and
    software Access Flag `AF` faults on aarch64, heavy-tier first, marks
    `evicting` in a 35-bit banded `VpnSet`, clears leaves while keeping
    `mapping_log` intact) → `request_epoch()` → after the epoch passes,
    Pass B (compress, index,
    commit `evicting -> swapped`, free physical frames immediately; faults
    hitting an evicting page cancel Pass A and restore the leaf).  Faults under
    pressure self-reclaim up to 32 count-1 own private pages (local
    `invlpg`/`tlbi vae1is`, zero IPI/epoch) before waiting briefly for the
    pager and dying with the exact death string (`out of memory: zram full`
    or `out of memory: nothing to page`).  Non-RFMEM forks alias swapped
    handles in `SwapAliases`; exit, `exec`, segment release, and `segfree`
    drain their spans to zero stored pages and zero arenas.  On aarch64,
    zram copies use boot-pre-mapped `SWAP_ALIAS_VA` (zero `KERNEL_VM` lock) and
    inactive user table walks switch only the calling CPU's private `TTBR0_EL1`
    so every user root table's slot 511 remains permanently self-recursive.
    `#c/swap` serves the donor's 7-line status block plus `zram:`, `pager:` and `tier2:`
    lines and r9's memory counters (`evictor:`, `palloc.hash:`,
    `palloc.pool:`, `blocks` — `#c/sysstat`'s until 2026-12-04, when that
    file took Plan 9's shape: a line per processor, ten numbers, 0666, a
    write resetting the counts). Writing `start` kicks the pager. The
    hostowner may write a decimal fd to attach a swap device through the
    architecture hooks, or `detach` to remove the block tier.
- **The take** (after the fixes in `d36ad34`, `6fd3f24`, `aa46221` and
  `39adde4`): the kernel's own accesses to user memory pin frames, and the
  pager's take had a look-then-use gap against them.  A taker now *marks,
  looks, clears*: it sets a software bit in every leaf that maps the frame
  and leaves it present (`PTE_RETIRING`, bit 11, on x86_64; `ENTRY_RETIRING`,
  bit 55, on aarch64), fences, and reads the pin counts; a pin it finds, it
  lets go (the mark off, the page resident); none, it clears the marked
  leaves only.  A pin counts up, then reads its leaf back — present, mapping
  the frame, unmarked — and stands; otherwise it unpins, takes `PROC_TABLE`
  as a barrier (every taker holds it from its mark to its clear or its
  let-go), makes the page resident again and retries, four times.  The
  sites are every tier's Pass A, the inline reclaim, the clean sweep, the
  commit closures, and a window's promotion (a pinned old page defers it).
  Two rules of a pass keep the small processes' pages where they are.  A
  fork in flight keeps a quarter of what the forking process began with in
  the heavy floor and holds the fallback tier: an eager fork copies
  page-for-page out of the parent's own pages, and the parent's log falls
  as the copy goes.  And a batch whose deficit is gone by its commit takes
  nothing — one reading of the deficit after the epoch wait, and every
  marked leaf goes back as a refused commit leaves it.  Two more of the
  same day after (`0d6fd0c`, `9ce923b`).  A leaf the clean sweep gives back
  is given back without the mark: the clear returns the entry as it stood
  before it, and a pin stands on the page again.  And the fork's arms take
  a source page as a syscall's pin does, with the leaf read before the pin
  as well (`proc::pin_source`, both architectures): the pager keeps a
  page's record until it frees the frame, and a pin taken on a leaf the
  pager has cleared is one the arm gives back at once — a moment the
  commit's free can land inside, and the frame is nobody's.  Until then a
  fork under a pager busy at its commit lost frames — on aarch64, hundreds
  in a gate, silently.
- **The 2 MiB block class**: a dense shared
  segment runs on 2 MiB pages, built as allocation and not as a collapse —
  nothing waits for 512 four-KiB pages to happen to be contiguous.
  - `port/src/palloc.rs` + `port/src/superpage.rs`: one `SuperpageResidency`
    line (64 bytes, 512 bits) per 2 MiB window of managed RAM, indexed by
    `pfn >> 9` and taken at `init_ranges`.  A window whose line is empty is
    a *block* of `blocks_free`; its 512 frames are in no 4 KiB pool.
    `alloc_block` takes one (zeroed outside the lock when it must be) and
    sets the line full, `free_block` is the reset, and `demote_block` turns
    a live block back into 512 active 4 KiB frames on the same frames.  The
    free that empties a window whose frames are all clean and the refill
    that zeroes a dirty frame make a block; a 4 KiB allocation never carves
    one while a frame is free in any pool and carves one when none is.
    Managed frames, the low water and the high-water target count a block
    as 512; `block_reserve=<n>` (default 64, 128 MiB) is what the pool
    reports and `#c/swap` prints.
  - The leaf: x86_64 `pml4_map_user_2m` writes `pa | PTE_PS | flags` into
    the page-directory entry; `pml4_leaf_slot_with_size` answers that entry
    with `PAGE_SIZE_2M` for any address of the window; `pte_swap_zero`
    refuses a `PTE_PS` slot and `pte_swap_zero_block` any other, so no 4 KiB
    path clears 512 pages; `pml4_unmap_user` never clears a 2 MiB leaf
    (`pml4_unmap_user_2m` does); `pml4_demote_user_2m_with_table` writes
    512 leaves into a table page the caller holds and swaps the entry for
    it with one Release store.  aarch64 `map_active_user_2m` writes the
    level-2 block descriptor (`map_user_2m_replacing_l3` hands back the L3
    table it displaces), `leaf_entry_with_size_mut` tells a block from a
    page, `demote_2m` and `unmap_2m` are its other two arms.  Demotion in
    place costs one new table frame a holder and 512 leaves to the block's
    own frames.
  - The record: `PageRecord::block(win_off, block_pa)` in the segment's
    page map (bit 51 of the payload marks a block) and one `MappingRecord`
    of `size` 2 MiB in each holder's log; `lookup_mapping` asks the
    window's base when the page's own record misses.  A new holder's fault
    anywhere in the window finds the block and installs the one leaf.
  - Adaptive promotion: `PROMOTE_THRESHOLDS = [64, 128, 256, 384,
    448]` faults a window.  At a threshold the faulting process marks the
    window `promoting` (a first touch answers `Again`; a resident page's
    fault blocks until the promotion is done and is woken by it), holds a
    `PromoFlight` — the pager's scans skip the segment while one is held,
    and the promotion first waits for any eviction in the window to clear —
    clears every holder's leaves in the window under `PROC_TABLE`, waits
    one epoch, takes a block (no block free: `NoBlock`, and the window
    retries at its next threshold), copies the resident pages into it and
    restores the window's swapped 4 KiB pages there too, publishes the
    block record, installs one 2 MiB leaf and record in every holder that
    had mappings in the window, and quarantines the old frames and the
    replaced table pages.  A sparse window — fewer than 64 faults — never
    pays.
  - Whole-block swap: Pass A marks the block record `evicting` under
    the window's base vpn and clears every holder's block leaf; Pass B
    compresses the 512 units into one pinned 4 KiB *handle-table frame* of
    512 handles, puts one `SwapEntry::HandleTable` in the index for the
    window, takes the record and frees the block once.  Page-in takes a
    fresh block — none free: the fault pages out another block, its own
    segments' first (`page_out_one_block_for_self`), and with none
    anywhere dies `out of memory: no 2 MiB block` — decompresses the
    512 units with each checksum checked, restores the record and frees the
    handle table.  A block is wholly in RAM or wholly out — save one case:
    with no block device, a block whose units do not fit the pool is
    demoted in place (`demote_incompressible_block`), so the 4 KiB pager
    takes its compressible pages and the noise stays resident.
  - Demotion also when a `segfree` or an exec's partition *cuts* a window
    (`span_partially_cuts_window`); a whole-window `segfree` does not.
    `demote_window` takes every holder's table page before it touches
    anything and, when one cannot be had, answers `out of memory` and
    frees nothing.  `free_block` is not called: the frames are 4 KiB frames
    again and the window is a block once its last one is freed.
  - `#c/swap` prints `blocks free= reserve= promotions= demotions=
    block_out= block_in= no_block=`.
  - The leaf against the pager: a first touch of a page or a window the
    pager is evicting cancels the eviction and restores the leaves Pass A
    cleared before it takes a reference (`cancel_shared_evicting`);
    `settle` and `settle_block` re-check under `PROC_TABLE` that the record
    still stands and nothing promotes or evicts it, and otherwise undo
    their own leaf and record there; the pager's commits clear each
    holder's leaf as they take its record.  Without this a leaf could
    outlive its frame (the recorded crash).
  - The attached list and the emptied table: a
    process's attached-segment list changes only under `PROC_TABLE`
    (`sharedseg::push_attached` builds the new list before the lock and
    swaps it in whole; `remove_attached` shifts in place under it),
    because the pager reads it on the other CPU under that lock to find
    a holder's base.  And a 4 KiB table that a release empties —
    `segdetach`, `segfree`, the brk shrink — goes back with its last
    page: `release_pages` looks with no lock, unlinks under
    `PROC_TABLE`, and frees the page after it.  A window whose leaves
    the pager paged out keeps its table until its pages come back or go.
  - The hot paths after the performance reading (2026-12-03): no page
    fault clones `Segments` (the ranges are read once through a
    reference); a resident user page costs one walk of the table in
    `ensure_user_resident`, and a present leaf is never asked about an
    eviction under `PROC_TABLE` (Pass A clears the leaf when it marks a
    page, so a leaf that stands is not being evicted); a page allocation
    reads the pool's deficit once; and a wait for a TLB epoch sends the
    shootdown IPI to every other online CPU and spins up to 16,384 turns
    before it sleeps a tick — on q35 a sleep is one 10 ms tick whatever
    was asked for, and a promotion's wait was 95 per cent of a shared
    segment's first touch.
  - A process waiting for a frame keeps its accessed pages:
    `Proc::frame_wait` counts the proc's own waits (the fault's slow
    path, the inline reclaim); while it is non-zero the pager's second
    chance leaves an accessed page alone without clearing its bit, and
    the clean sweep skips it.  A waiter cannot touch its pages, so aging
    them made its whole working set look cold and the pager spent its
    frames on the very page-in the waiter was blocked on (the
    `swapstress oom` livelock, `af79eac`).  The rule is for pages: a 2 MiB
    block is aged whatever its holder is doing (`b64e1ca`), since its
    page-out frees 512 frames for the one page-in it answers, and a
    process that faults on every step is waiting at almost every look of
    the pager — under the rule its blocks were never aged and the pager
    fed on its cold text instead.
  - aarch64 returns a process's intermediate page tables at exit and
    exec (`RootPageTable::free_user_tables`: the root's entries first,
    each flushed, then the tables), as x86_64's `mapping_tables` long
    did.
- **TCP and UDP over IPv6**: every socket is built in both
  families from the conv's 16-byte addresses — tcp's connect and its
  listen pop, udp's bind, write, receive and headers-mode prefix — so a
  v6 remote connects, a v6 call is accepted, and a v6 datagram goes and
  comes (previously only the icmpv6 leg spoke v6).  findlocalip
  gives a loopback-class remote a local of its own family.  The dial
  text is the kernel's unbracketed form (`tcp!::1!7`); the bracketed
  `[::1]!7` parses too and the kernel prints one line for it.  A
  connect the protocol refuses before any handshake leaves the conv
  Idle (the donor left it Connecting).  The loopback medium takes
  `add ::1 /128`; the net gates type a v6 leg there.
- **A raw program** (`sys/src/libstd_r9/examples/segtest`, the gate's
  leg for the family): no std, its own `_start` (the overlay's `rt.rs`
  without the runtime), the overlay's `raw.rs` included by path.  `cargo
  xtask std` builds a program whose root says `#![no_std]` against `core`
  alone, by the same three steps (when the converter existed it took a
  program with no writable static, its data and bss empty; an ELF64 has
  no such limit, and `elftest` carries both).  The std gate's ten
  `segtest-*` stages: a stack with a read-only guard at its foot, the
  guard reads and the stack keeps a write, a child dies by name on the
  guard and is reaped, `segfree`'s zeros, a shared segment shows a
  child's write, the three refusals, detach.

- **The std's test suite** (`sys/src/libstd_r9/tests`, the package
  `stdsuite`): one libtest target, a member of the chain image
  as `/amd64/bin/stdsuite`, run with `--test-threads 2` — each test a
  process of its own (`-Zpanic-abort-tests`; a child that exits `50` has
  passed), a module per backend, and a fixture an `#[ignore]`d test that
  the test naming it runs through `__RUST_TEST_INVOKE`.  What the kernel
  keeps as it has it is pinned with the mechanism in the comment
  (`limit_…`: a sleep may end a tick early; a note pulls no process out of
  `rendezvous(2)`; through a mount a file server's error is the kernel's
  own line), and what the std does not build is pinned by name
  (`not_built_…`).  Upstream's own `library/std/tests` of the pinned
  nightly — twenty-eight programs — are built over the overlay into the
  suite gate's image (`/t/<name>`), their results in
  `sys/src/libstd_r9/upstream/RESULTS.md`. `xtask::std_upstream::PINS`
  records the expected statuses and test counts. A join uses `waitstop`
  on `#p/<pid>/ctl`, which returns at exit. A
  program's exit posts `kill` to its threads and, where one is left
  (parked in `rendezvous(2)`, where the kernel's note does not reach, or
  never named by a spawner the `kill` took first), closes the program's
  descriptors itself.  Building the suite found four defects of the
  kernel's on the one descriptor table a family's threads share, each
  fixed with its red kept: `pipe(2)`'s pair under one lock, `fstat`,
  `fwstat` and `seek` riding a reference, the last sharer's claim in one
  step (`Arc::into_inner`), and `await(2)` taking a note.

### The image table and native ELF64

Rust userland runs as static ELF64. The loader retains Plan 9 `a.out`
compatibility; both formats feed the same image table.

- **The table (`port/src/image.rs`, `#![forbid(unsafe_code)]`).**  A
  process image is at most sixteen loadable segments —
  `{ va, mem_len, file_off, file_len, exec, write }` — and the entry.
  `Segments` carries it as `image`, with `heap` the one range a break
  moves; the three ranges `text`, `data` and `bss` are gone, and an
  a.out's bss is the heap.  A page is one frame: two segments may touch
  it, and it then takes the permission of the segment that starts
  highest and holds both segments' bytes — what cannot be one frame is
  refused at exec, never mapped wrong.  Every consumer asks the table:
  `classify` (a page's kind, and what it reads), `cache_key` (a whole
  read-only page of the image is every process's alike, keyed by its page
  of the file; every other page is the process's own under a salted
  key), `private_page_ranges` (the pages an RFMEM sweep and the
  swapped-page move walk), `reach` (how far a syscall buffer may run on
  from a byte of a load), `zero_span` (a writable load's zero pages,
  where `segfree` frees), `page_ranges` and `taken_ranges` (what a
  segattach and a new exec's division take as taken), `is_exec` (a note
  handler's and a resumed pc's page).  An ELF's
  heap begins at the page after the whole image (`heap_floor`).
- **`SegKind::Rodata`** is the mapping log's kind 7 on both
  architectures: read-only, not executable, file-backed, never swapped,
  under the page cache's read-only class.  A write to it kills the
  process as "a write to read-only data"; a kernel write into it through
  a syscall buffer is refused as a write to text is ("usermem: write to
  read-only data"), and a kernel read pages it in.
- **The reader (`port/src/elf.rs`, `#![forbid(unsafe_code)]`).**  The
  kernel's whole knowledge of the format: the 64-byte header, the
  program header table (at most 64, 16 loadable) and the loads they
  name.  It reads no section table, no symbols and no relocations — a
  shipped binary keeps its symbols for other readers.  Refused by name:
  a short header; not an ELF64; not little-endian; a position-independent
  executable (`ET_DYN`); not an executable; another machine; more than
  64 program headers; a program header shorter than 56 bytes; and the
  three header types r9 cannot honour — `PT_INTERP`, `PT_DYNAMIC` and
  `PT_TLS`.
- **The exec.**  `read_image` tells an ELF64 by `\x7fELF` ahead of the
  a.out magic, reads the header and then each program header through
  the backing's window one at a time (a short read is "exec: truncated
  binary"), and hands the loads to `Image::new`, sorted by address.  It
  refuses, by name and before any page is mapped: no segments, more than
  sixteen loads, an empty segment, more file bytes than room, a segment
  both writable and executable, a load at or above `USTOP`, a truncated
  binary, a read-only load whose file offset and address disagree modulo
  the page, loads that overlap, loads that share a page and disagree,
  two read-only loads that map one page of the file at two addresses, an
  entry outside an executable segment, and a private page above 16 TiB
  (the page cache's key holds 32 bits of page number).  Each load maps
  with exactly its flags; aarch64 maps the private pages eagerly, as it
  does for an a.out.
- **The toolchain.**  The link layout
  (`sys/src/libstd_r9/ld/<arch>-r9-user.ld`) begins the image at its
  base on a page, leaves the ELF and program headers on a page no load
  names, and gives the text, the rodata and the data+bss a page-aligned
  load each; each example's profile says `debug = 0`, `strip = "none"`.
  `cargo xtask symbolize <elf> <pc>…` reads `.symtab` by hand and names
  an address with the symbol whose bytes hold it, as `name+0x…`.
- **The leg.**  `elftest`, a raw program on both architectures, states
  its own image — the data, the bss, the rodata, the heap from the page
  after `_end` — and each permission by a child's kill, the kernel's
  line matched by the pid the program printed; the gate names the
  fault's pc through the symbols (`elftest::write_rodata`);
  `elftest refuse /bin/elftest` requires the kernel's words for each of
  25 malformed copies of itself and runs the unpatched copy from the
  same directory.  The std gate's leg 4c3 and the last leg of aarch64's
  swap gate.
- **What the bytes depend on.**  Two checkouts of one commit do not
  build the same program: cargo hands the crate another `-C metadata`
  under `-Zbuild-std` in another directory, so every symbol's crate
  disambiguator differs, and the file with it (the recorded ELF loader
  finding 11).  `symbolize` reads each file's own table.

## x86_64

The q35 path takes Multiboot2 facts, builds the kernel mappings and uses
ACPI's MADT to find processors. The bootstrap CPU starts APs through
`ap_trampoline.S` with INIT/SIPI. `%gs:0` identifies the current `Mach`;
each CPU installs its descriptor tables, TSS, syscall entry and local APIC.
In xAPIC mode the LAPIC at PA `0xfee00000` is accessed through `proc::kaddr`'s
shared kernel MMIO alias, valid across CR3 changes. x2APIC uses MSRs; the
IOAPIC still uses the kernel MMIO alias.

The regular and special IDT entries in `trap.rs` record whether **this
entry** swapped GS. Saved CS alone does not resolve a nested entry in the
middle of another swap sequence. After saving the interrupted r12, the
common path carries the witness in callee-saved `%r12d` across Rust dispatch
and any context switch. The return path tests it before restoring r12.
`SYSCALL` from ring 3 has its own entry; the ABI uses BP for the number,
SP+8 for the first argument and AX for the result.

Unlike arm64, `exec.rs` leaves writable image data and zero fill to the
demand pager. `STACK_EAGER_PAGES` seeds **64 user stack pages**, including
the Tos area, so the argument strings and pointer array can span pages.
The kernel stacks are separate: `kstack.rs` uses a boot-reserved arena;
`directmap::arm_guards` splits the mapping to leave each guard unmapped.

### The virtio-blk disks

`platform/q35/pci.rs`'s PCI walk takes both virtio-blk ids — the transitional
`1af4:1001` and the modern `1af4:1042` — into four discovery slots, and the
bind is a disk at a time: the BAR the firmware assigned, kept, sized and read
back, or moved by the `blkbar=<address>` boot token with the memory decode off
across the move's two writes (a BAR written low half first answers between the
two writes at its old high half over its new low one — on one gate's machine
that address was the NIC's, and QEMU left); the
capabilities' extents held to the BAR; the features negotiated and printed;
the cache decided; five pages for the queue; the notify's reach; the driver
ops published to `port`'s `devsd` (below); and one IDT vector (`0x22`) for
every disk, each GSI routed by `ioapic::enable`.  `sd` in
`lib/config_q35churnshell.toml` carries the device in every gate kernel of
that profile, and a disk-less boot is legal.

## riscv64

This workspace member has its own platform cfgs. It is outside the two
active kernel gates; the boot and SMP descriptions above cover virt on
aarch64 and q35 on x86_64.

## port

The shared code calls architecture hooks for operations such as blocking a
process, sending an IPI or accessing a device. The workspace's
`undocumented_unsafe_blocks = "deny"` lint is inherited by `aarch64`,
`x86_64`, `port`, `ds`, `crypto`, `fossil` and `venti`. The `port` floors
are `globalalloc`, `mcslock`, `devip_waker` and `framestore`; the first
keeps pointer operations outside the index-based QuickFit allocator.
See [UNSAFE-AUDIT.md](UNSAFE-AUDIT.md) for current locations and scope.

### Scheduler and stack ownership

During normal exec bootstrap, CPU 0 claims the first process as Running
before starting secondaries (PSCI `CPU_ON` on virt, INIT/SIPI on q35).
`port/src/sched.rs` supplies per-CPU run queues; the arch `pick_next` checks
that a popped or stolen process is Ready and no CPU owns its stack. A
preempted process first parks its kernel context with `swtch`. Only on the
scheduler stack can `release_left_proc` surrender `on_cpu` and requeue it.
Otherwise a sibling could start executing on a stack the first CPU was
still using. Exit similarly defers the final reap. A waiter registers before
parking; a concurrent wake publishes `wake_pending` under the process table
lock so a wake between registration and blocking is not lost.

### The namespace core

`port/src/namec.rs` walks from the process's slash or dot channel, or from
the device attached by a `#` rune. `pgrp.rs` keeps ordered union chains:
`MBEFORE` goes at the front, `MAFTER` at the end, and `MREPL` replaces the
chain. The underlying directory participates unless the first mount replaces
it. A failed walk can fall through to another member. Open and stat follow
a final mount; a bind target must identify the original mount point. A 9P
redirect clones the server fid with a zero-name `Twalk` so closing a walked
channel cannot clunk the mount table's fid.

`rfork` shares namespace, environment and descriptor groups by default.
`RFNAMEG`, `RFENVG` and `RFFDG` copy their respective groups; `RFCNAMEG`,
`RFCENVG` and `RFCFDG` start empty ones. Without `RFPROC` this changes the
caller. `#e` resolves the operating process's environment group, not the
group that first walked the channel. `#d/N` opens the caller's descriptor;
`#s` lets a process post a descriptor by writing its number to a service file.

`Chan::dup` copies the offset and accounts for open device references,
including the guest-open count on `#P`. In contrast `FdGroup::op_ref` leaves
the descriptor installed while a syscall works outside the group lock. Its
temporary channel shares fid and `ORCLOSE` references without a new device
open. `op_done` writes the offset back if the slot is occupied, then releases
that reference. If the descriptor closed mid-operation this can be the last
reference, triggering `Tclunk` or local removal under the caller's fd-group
lock. `install_pair` finds and fills both pipe slots in one locked visit.

### Pipes and mounted files

`devpipe.rs` uses a single shared pipe with two cross-connected 4 KiB queues:
end `i` reads queue `i` and writes queue `1-i`. An empty open queue blocks;
after the peer closes, queued bytes drain before EOF. Large writes can
proceed in pieces. In particular a paqfs server reads and writes the same
end without reading its own replies.

`devmnt.rs` negotiates `9P2000` with `fversion`; sealed sessions use dialect
adapters. An `Mnt` multiplexes outstanding RPCs by tag. A writer token
serializes frames; a separate reader token covers the header and body and
lets one reader route replies to other owners while waiting for its own.
Other owners check their slots and park. Unmatched late replies are dropped;
callback tags have their own queue. No spinning lock may span a blocking
receive. The data cap is `min(msize, PIPE_Q_CAP) - IOHDRSZ`, **4,072 bytes**
at the default offer of 8,192 (4,096 minus 24). The client bounds the frame
before reading its body and checks the expected reply type or `Rerror`.

### console

`console.rs` is the kernel's two print paths and the lock each takes: `print!`/`println!` for THREAD context and `iprint!`/`iprintln!` for INTERRUPT, exception-dump and PANIC context — Plan 9's `iprint`, in the shape the donor `r9os/r9` keeps it (backported 2026-12-06).  One lock, `PRINTLOCK`, is held across a WHOLE formatted call: the default `fmt::Write` calls `write_str` once a piece (each literal and each formatted argument), and with the lock taken a piece two CPUs' lines interleave mid-line — first seen when the x86_64 `-smp 2` boot began running processes on both CPUs, and every gate marker is a line.  The other, `IPRINTLOCK`, belongs to `iprint!` and is only ever TRIED — once without a clock, for at most `IPRINT_WAIT_US` (100 ms) with one — then the report prints anyway; `iprint!` masks interrupts for its whole length, never takes `PRINTLOCK`, and allocates nothing.  So a CPU wedged inside a `print!` (it holds `PRINTLOCK` for good) cannot silence another CPU's panic, and a CPU that panics INSIDE a `print!` still reports — through one lock its own report waited on that holder for good (seen in a guest on both architectures: with the panic handler through `println!`, the wire ends at the half line; through `iprint!`, `panicked at …` and the message follow it).  The lock order: both are leaves (a uart's `putb` takes no lock above its own register access) and the uart cell's lock is held for the copy of a reference alone — no path holds one print lock while taking the other.

Three rules.  **No `Display` or `Debug` implementation prints**: `print!` does not re-enter (a `print!` made while formatting inside a `print!` waits on `PRINTLOCK` for its own holder; the panic handler prints through `iprint!`, so a formatting panic is still reported).  **`print!` in an interrupt handler is a panic**: each architecture marks its handler — `port::console::enter_interrupt` at `dispatch_irq`'s start and `leave_interrupt` after the EOI, before `preempt()`, which may switch away — and from the mark to the EOI the path is `iprint!`: the stray-interrupt line, the tick's line, virtio-net's four, the panic handler, the exception dump.  The mark is a depth (an aarch64 entry from EL1 leaves the interrupt mask as it found it, so one handler can be taken inside another): one relaxed add and one relaxed subtract an interrupt, on a slot only its own CPU touches.  The scheduler's continuation (`sched: switch`, the wedge dumps) runs past `leave_interrupt`, on the scheduler stack with interrupts masked and locks taken — thread context to the tripwire, and it keeps `print!`.  **An `iprint!` in a live interrupt handler stays short** — under 80 bytes (a byte is 87 µs at 115200 baud), since interrupts are masked for its whole length; multi-line dumps belong to fatal traps and panics, where nothing is left to delay.

`ConsoleClock` (`set_clock`, a publish-once cell like `port::smp`'s hooks) is the architecture's monotonic microseconds or `None` — the TSC at the rate the timer was armed with on x86_64, CNTPCT_EL0 over CNTFRQ_EL0 on aarch64's virt — read without a lock; `None` (before the timer's init, after one that failed loudly, on any other platform) makes `iprint!`'s wait one try.  Seven pins at the crate root (`console_tests.rs`, over a fake uart that tags every byte with its writer): a report through a wedged print, four printers' 800 lines whole (the pin has teeth: the trait's default, a lock a piece, tears them), the interrupt path masked for its length and restoring the caller's state, one try without a clock, the bounded wait (a 1 kHz clock: a try a read, the bound to the read), the tripwire, and its depth.

### devcons

`devcons.rs` serves `#c`. Cooked input handles erase, line kill, Enter and
EOF; DEL discards the partial line and posts `interrupt` to readers' note
groups. `consctl` switches between cooked and raw input. `RFNOTEG` lets
a shell run in a different note group from its parent. `#c/sysname` starts
empty; a hostowner write replaces the name. `#c/bintime` and `#c/swap`
expose clock and memory state. `port/src/errstr.rs` implements the process
error-string exchange used by `ERRSTR`.

### fdt

`port/src/fdt.rs` parses a bounded byte slice. The arm64 boot callers read
the header's total size first, then pass the full mapped DTB to the parser.

### mcslock

`Lock` queues contenders with caller-provided MCS nodes. `IrqSpinLock`
masks local IRQs and restores the prior state on release. Ranked acquisitions
follow the order in `port/src/smp.rs`: in particular `VmShared` (30) precedes
`ProcTable` (50), followed by `SwapStore` (55), `SwapIndex` (56), `PageOut`
(57) and `RunQueue` (60). Drop the NIC's `NetIrq` (90) guard before ingress
and wake callbacks, which can take other locks at the same rank. In `devip`,
`TABLES` is unranked; callers enforce `TABLES` → `STACK` (`DevNetStack`, 14).

`OnceStatic` publishes static references by release/acquire synchronization.
`republish` does not invalidate previously read references. Cross-CPU use
requires a shareable payload, and generic locks require that transferring
their payload between owners be valid; the APIs do not enforce all these
bounds. Likewise a successful TPHT seqlock validation checks the snapshot,
not the lifetime of its backing allocation. Consumers must keep a retired
table alive until readers that could have borrowed it have quiesced.

### paqfs

`port/src/paqfs.rs` is the kernel's `no_std` reader over a memory-resident
archive. The writer is `tools/r9-mkpaqfs`; `examples/paqfs` serves files
over 9P. `open_image` checks the 44-byte small-form header (`0x529AB12B`)
and 28-byte trailer (`0x6B46E688`, root DirBlock offset), not the trailer's
SHA-1 digest. `read_block` validates the 12-byte block header (`0x198A1CBF`),
type and encoding. Uncompressed blocks occupy a full block; raw DEFLATE
output is bounded by the block size. Adler-32 covers the **decoded** bytes
and starts at zero, matching the Plan 9 format rather than the usual RFC 1950
seed. `root_dir`, `read_dir`, `walk` and `read_at` need no shared cursor.
`port/tests/paqfs_test.rs` exercises fixtures and malformed inputs.

### virtio

`port/src/virtio.rs` implements the modern PCI transport, feature negotiation
and split queues in safe Rust. The architecture implements `CommonCfg` for
registers and `RingMem` for DMA memory and notification. `negotiate_with`
requires `VERSION_1` and accepts a device-specific mask. Queue setup writes
`queue_enable` last; notifications follow `DRIVER_OK`. Release/acquire
fences order descriptor publication and used-ring consumption. Host tests
record the order of operations against mock registers and rings.

The NIC accepts MAC and STATUS without offloads. Its two-descriptor chains
pair a 12-byte header with a payload. The driver checks used IDs and lengths
before accessing a slot. Above `devether`, `devip` implements the Plan 9
file interface over smoltcp 0.14. The separation lets the kernel own the
device and conversation semantics while smoltcp runs the protocol engines.
`conv::NCONV` is **64 per protocol**. The live Ethernet interface enables
IPv6 SLAAC; scripted Ethernet and loopback do not.

`BlkQueue` admits **one outstanding request per queue** because the slot
page is shared. IN/OUT uses 1–8 whole sectors, FLUSH no data, and DISCARD
one **16-byte range**. The block mask includes FLUSH, CONFIG_WCE, RO and
DISCARD when offered. On completion the driver checks the chain head,
written length and status; the status starts with a non-success sentinel.

### Desktop and device files

`namec` registers `#G` (GPU), `#i` (draw), `#A` (audio), `#V` (VM) and
`#P` (VirtIO port). An attach arm alone does not imply a hardware backend
is available. Kernel `#i` exposes `new`, `mouse` and per-client draw files.
`sys/src/libstd_r9/examples/rio/src/windev.rs` serves `/dev/winname` and
per-window `mouse`, `cons`, `wctl` and related files. Blocking reads run
off its 9P dispatch loop.

`sys/src/lib/r9-venus` maps host-mappable staging blobs through the transport.
`MappedBlob::attach` keeps the blob; `attach_ref` keeps only its context.
Both depend on the transport keeping initialized memory stable and exclusive
until detach. Range checks and a mutable borrow of the wrapper alone cannot
establish that another mapping does not alias it.

#### VirtIO-GPU, Venus and the desktop

`port/src/virtio.rs` carries the modern virtio-gpu transport and synchronous
controlq; both architectures bind `1af4:1050`, negotiate
`VIRGL | RESOURCE_BLOB | CONTEXT_INIT` and take the Venus capset-4 branch
when the host offers it (`decode_capset_info_resp` reads QEMU's 40-byte reply
and `select_venus_capset` stops at its zero entries). The hostmem aperture is
BAR 4; `RESOURCE_CREATE_BLOB`/`RESOURCE_MAP_BLOB` through it backs
host-mappable staging blobs and the boot-time `devgpu: blob map selftest` and
`devgpu: readback selftest` markers. T5's `x86_64/lib/config_q35desktop.toml`
adds virtio-input (keyboard runes to `/dev/cons`, tablet to `/dev/draw/mousex`),
host-mode scanout and live resize; both desktop kernels bind the same B8G8R8A8
scanout format. `#G` and `#I` enforce Plan 9 owner/permission checks and, for
a bound principal session, the capability GID in its effective group set
(`gpu` is GID 3 for `#G` clone: `port/src/devperm.rs`, `port/src/principal.rs`).

`sys/src/lib/r9-venus` speaks the Venus command stream directly
(`protocol`, `ringless`); `sys/src/libstd_r9/examples/gfx05` creates a
host-visible `VkDeviceMemory`, exports it as a `#G` blob, renders the triangle,
waits for its fence inside the submission, reads the blob back through `#G`'s
`load`, and presents it into a rio window. The kernel's present protocol
(`HostBlit::blit`) returns the copy's rows into the destination image as well
as the scanout; `#G`'s ctl `blit` remains the root draw. The Venus oracle
(`gates/gpu/venus-oracle`, flake check `venus-oracle`) decodes the same streams
with virglrenderer's own `vkr_cs` in `r9-venus`'s and `gfx05`'s tests. The
desktop configuration is shared (`gates/nix/desktop.nix`; per-arch nodes differ
in `system.arch` and `boot.kernelProfile`), booted by `desktop-a64.nix` and
`desktop-x64.nix` through the `boot-r9-desktop` alias (the paqfs desktop path
is retired); `gfx05-a64` runs on the release `virtdesktop` kernel. The shared
evidence rules and their results are in `docs/r9-desktop-convergence-plan.md`
§9.2–§9.5.

### devsd

`port/src/devsd.rs` serves `#S`: `sdctl`, `sdF<n>/ctl`, `sdF<n>/data` and
named partitions. `sdctl` reads empty and refuses writes; `part` and
`delpart` operate on a unit's `ctl`. The control files require hostowner
for write access. There is no SCSI `raw` node. I/O is byte-addressed,
clipped to the partition and a 2 MiB transfer limit. At or past the end,
a read returns zero and a write fails. Partial writes need a read-modify-write
of the affected sectors.

The PCI drivers publish `SdDriverOps`. One transfer owns a unit at a time;
the IRQ side calls `devsd::completed` under the same synchronization used
to register waiters. `TABLE` holds the tree and driver operations outside IRQ
context. `XFER` uses `BlkIrq` (91); keep allocation and driver calls outside
the critical section. `DevsdSwapDev` exposes the disk to the block swap tier.

**What it costs** (recorded, not optimized): a read request 37–65 µs under KVM and 0.48–0.66 ms under TCG on x86_64; a write is one host flush.  One transfer at a time a unit and 4 KiB of bounce a request.

### Storage and reachability

`venti/src/format.rs` lays out a 64 KiB header region, tag slabs (1 KiB
per 64 KiB data super-block) and data. The default arena covers 1 TiB,
so a dense bit per super-block costs 2 MiB **per arena** before metadata.
That is not a sweep-wide bound. `venti/src/gc.rs` uses arena-local indices
for presence minus reachability and retains presence maps for all touched
arenas. Occupancy uses full arena capacity, even on a partial scan.

`fossil/src/gc.rs` walks surviving roots and supplies the reachability
marks. It tracks parsed directories by score and pointer depths by global
super-block number, separately from those local marks. Reaching the same
block does not by itself establish that a directory was traversed or that
another pointer path is within the depth bound. `MarkIncomplete` stops the
sweep before consolidation, tag removal or TRIM.

### Migration target tree

`examples/migd/src/vfs.rs` exports `/mnt/mig`. Opening `sessions/new`
allocates a frozen target session and returns the session **ctl qid**. The
open fid uses the ctl handlers, initially answering `sid <n>`, but `stat`
still reports **new** and its qid. Under `sessions/<sid>`, `mem` stages
4 KiB pages at `vpage_idx << 12`, and `snap` accepts a canonical
identity-bearing `R9PSNAP\0` snapshot at offset zero: a fixed 64-byte header
with reserved-zero version bytes, the process state, and a mandatory trailing
`R9LOGIN\0` principal block. The total snapshot is at most 1,048,552 bytes and
the identity block at most 197,264 bytes. The daemon's `pager_stage` adapter
scrubs a superseded frame without decrypting it, drains retiring generations
before key destruction and scrubs staged frames on rollback. This is separate
from the kernel's mounted-image path below. The full identity-bearing
migration path is described under
[Mesh identity, discovery, transport, and authorization](#mesh-identity-discovery-transport-and-authorization).

### pager_bridge and the sealed-frame demand pager

`port/src/pager_bridge.rs` joins `MeshLane::BulkPage` to demand faults.
After both header and payload MACs verify, `stage_verified_bulk` decrypts
the parameters at ChaCha20 counter 0 and stages the **still encrypted**
4 KiB data pages. Each `SealedPageTicket` lives in the `AeadBackingTable`
(`ds/src/aead_pager.rs`). A fault claims a sealed slot for decryption;
other CPUs retry while it is `DECRYPTING`. The materializer uses counter
`1 + 64 * pkt_page_idx`. A rekey must materialize remaining sealed frames
of the retiring generation before scrubbing its keys (`rekey_step_with_drain`,
`drain_mount_generation`).

On both architectures `exec.rs` can stage eligible text pages of a mounted
executable with `devmnt::read_sealed_pages`. `fault.rs` consults the pager
registry by pid and address. The actual frame writes are in `aead_fault.rs`:
`commit_page` runs under `fpu::with_simd`, keeps the faulting 64-byte line
hot and streams the other lines (`MOVNTDQ`/`VMOVNTDQ` and `SFENCE` on
x86_64, `STNP` and `DMB ISH` on arm64). The SIMD paths scrub scratch
registers before restoring user state. Arm64 also synchronizes executable
pages as described under [Virtual Memory](#virtual-memory). This path deals
with wire ciphertext, separate from anonymous memory and block swap.
`pager_bridge::selftest` exercises a fault and a retirement drain at boot;
`port/tests/aead_pager_test.rs` covers contention and rekeying on the host.

## 9P2000.aead protocol foundations (2026-12-23)

The foundation layer establishes the protocol machinery without enabling any new
feature. `port/src/features.rs` carries the feature-mask type, the bits 0..5
registry with dependency closure and intersection, the mount/server policy API
and `IMPLEMENTED_FEATURES = 0`. `Tversion`/`Rversion` parsing accepts the locked
optional tails after `version[string]` (trailing lengths 0 or 4 for `Tversion`;
0, 2 or 6 for `Rversion`; a missing mask means zero), with one compatibility
retry when a server rejects the tail and full-version-frame absorption into the
handshake transcript. Every negotiated mask stays zero, so peers that do not
negotiate extensions and the q35 boot-to-rio path are unchanged.

Ingress rejection is structured: `port/src/chan/ingress.rs` reports the stage,
generation, lane, optional sequence, duplicate status and `payload_mac_failed`
flag, while callers that do not opt into lossy handling wrap it in the historic
fail-closed `Closed` outcome. The sealed/local adapter boundary preserves
authenticated extensions (`WireExtensions` and the `MntIo::take_extensions`
read-half hook) instead of flattening them away.

Callback correlation uses per-session tags with `CallbackKind` (`LeaseRevoke`
now; `RasEvent` reserved for RAS callbacks) in `port/src/callback.rs`;
acknowledgements match tag and kind, and lease acknowledgements validate QID
and generation. The ordered Control seal/write queue and asynchronous idle
callback pump form the callback foundations. `port/src/clock.rs` provides monotonic millisecond
timers over `smp::ticks()` for ACK delay, RTO, revoke and rekey deadlines, and
datagram mode is an explicit configuration choice rather than a constructor
default. `r9term-proto` skips unknown advisory TLV records cleanly like `r9-9p`,
and its tests no longer use bit 9.

This foundation layer enables no feature bit, new opcode, NACK, pager manifest,
RAS event, burst journal, checkpoint sharding, or forwarding behavior; each
lands only in its own later layer.

## Reliable BulkPage (2026-12-23)

Reliability sits behind the negotiated `FEAT_SACK_NACK` feature bit.
`IMPLEMENTED_FEATURES` remains zero and the default mount/server policies
remain zero, so sessions that do not negotiate it are unchanged and
reliability is enabled only by explicit policy; `FeaturePolicy::validate`
accepts the known reliability bits (`FEAT_SACK_NACK` requires
`FEAT_DATAGRAM_WINDOW`), while datagram transport semantics remain an explicit
`TransportConfig` choice.

`port/src/chan/reliability.rs` holds the generation-scoped receive ACK tracker
and bounded send-side retained store keyed by
`(direction, generation, BulkPage, seq_nonce)`. The 24-byte `EXT_SACK_NACK`
value is a typed bit-8 advisory record (32-byte padded TLV):
`cum_ack_seq_le`, `sack_bitmap_le`, `nack_seq_le`. Sentinel-safe `ack_floor`
and SACK-bit arithmetic, cumulative and selective retirement, monotonic ACK
processing, and immediate storage release follow the RFC §4.5.1 rules. Before
sealing a BulkPage frame the sender enforces the 48-frame sequence distance,
`next_seq >= ack_floor`, and the retained-byte budget (512 KiB default, hard
ceiling `48 * 32 KiB`; exhaustion is retryable backpressure and consumes no
sequence number). Retained frames hold the exact sealed inner packet and are
replayed byte-for-byte; the outer route shim may be fresh. The 32-byte record
is included in `Exts::encoded_len` and `data_capacity_with`, with the record
reserved from Rread/Tread/stream capacity when `FEAT_SACK_NACK` is active;
`r9-9p` and `r9term-proto` mirror the codec, 32-byte accounting, and
feature-gated tag rules.

`Tack`/`Rack` (142/143) are Metadata frames with `NOTAG`, an all-zero
`FidHandle`, empty body/`HAS_PAYLOAD = 0`, and exactly one `EXT_SACK_NACK`
record; a standalone ACK is 76 bytes and is never itself ACKed. Receive ingress
records every BulkPage frame, including zero-payload frames, when the feature
is negotiated. A duplicate valid BulkPage frame is re-authenticated and
refreshes/schedules ACK state without redispatching the body to VFS, stream,
pager, or application. NACKs are generated only from detailed
Stage-1-pass/Stage-2-fail outcomes, deduplicated by full identity, suppressed
for covered sequences, and limited by a 20 ms per-sequence cooldown and a
16-per-100 ms aggregate allowance with a 128-entry history. Coalesced standalone
ACKs use a 5 ms default ACK delay (clamped 1–10 ms); reverse BulkPage traffic
piggybacks ACK state when available; NACK-bearing standalone ACKs emit
immediately subject to limits. RTT/RTO uses monotonic milliseconds (initial
100 ms, min 20 ms, max base 800 ms) and truncated exponential backoff capped at
8x base. `Session::poll_timers`, `MeshPeer::poll_timers`, the sealed client
`pump_reliability` idle path, and `ExportSession::handle_packet` /
`poll_reliability` drive timers.

Rekey draining is per BulkPage send direction for both peers: before its own
`Trekey`/`Rrekey` MARKER an endpoint pauses new BulkPage sends in that direction
and waits up to 5 s for retained generation-`g` frames to retire. `REKEY_CANCEL
= 3` is valid in either control direction with candidate generation `g + 1` and
zero confirm before any cutover, preserving retained generation-`g` data and
resuming `g`; MARKER/CANCEL crossing, post-cutover cancellation, bad candidate
state, or inability to stay below the hard sequence ceiling fails closed and
zeroizes the session. Host gates (eleven pins in
`port/tests/aead_p1_reliability.rs`) cover the default and scalar crypto
backends; q35/boot-to-rio venue evidence remains outstanding.

## RAS callbacks and binary producers (2026-12-23)

RAS callbacks sit behind the negotiated `FEAT_RAS_CALLBACKS` feature bit.
`IMPLEMENTED_FEATURES` and default policies remain zero, so sessions that do
not negotiate it exchange no RAS opcodes or TLVs; an explicit mount/server
policy selects the session-wide all-kind subscription. The
structured header check enforces the server callback tag range
`0x8000..=0xFFFE` and an all-zero `FidHandle`; emission and dispatch are gated
on the negotiated feature.

`Tfault_event` (140) and `Rfault_ack` (141) travel on Control with exact
60-byte event and 9-byte acknowledgement bodies and no extension TLVs; the
sealed frames are 136 and 85 bytes respectively. `port/src/ras.rs` decodes and
validates kind 1–5, severity 0–3, reserved byte 0, `pid == u32::MAX =>
proc_gen == 0`, and source-node identity against the bound authenticated peer.
Event dedup is per `(Rversion subscription epoch, source_node_id, event_seq)`
with a per-source high-water mark and bounded recent set: a duplicate is
acknowledged `Accepted` without re-enqueueing, an older unseen sequence is
`Stale`, and invalid/malformed input is `Invalid`. The client ring is bounded
(default 64) and applies the oldest-info/warning discard policy with a
persistent overflow counter; duplicate events do not consume capacity.
`port/src/devmnt.rs` services pushed callbacks from the asynchronous idle pump
(`poll_idle_callbacks` via `poll_sessions`) and writes `Rfault_ack` on Control.
Server callbacks are sealed and written under the `OrderedControlQueue` shared
with lease revocations, with per-session callback tags and pending-kind
correlation; RAS acknowledgements match only `RasEvent` tags and never touch
lease-broker state, while duplicate/unknown RAS acknowledgements are ignored
without error.

`EXT_OBINARY` is latched per open through `devmnt` and `exportfs` (`OpenFormat`
on `Topen`/`Tcreate`, cleared on clunk/remove/retire; later reads use the latched
format), with `namec` passing the open-mode latch (`O_BINARY`) to the devices.
`port/src/devras.rs` provides `#r` (`/dev/ras`) `events` and `overflow`: ASCII
is the default, binary `events` returns fixed 60-byte records and rejects
unaligned offsets or partial (non-multiple-of-60) reads, and binary `overflow`
returns one persistent 8-byte little-endian count and rejects unaligned or
short reads. `port/src/devproc.rs` adds the versioned fixed 256-byte
`R9PSTAT1` v1 binary `/proc/<pid>/status` record with bounds-checked field
lengths, 256-byte-aligned whole-record reads, and an unchanged ASCII default.
`r9-9p` carries the matching opcode/RAS codecs, per-open format state, and
versioned binary status codec. The producer layer wires
`publish_local_event` hooks for mesh link-degradation transitions, union layer
degradation, GPU fault-counter thresholds, task-migration lifecycle hooks
(callable hooks tested directly; no live migration-engine call site yet), and
the RK3588 thermal alarm monitor fed by `PwmFan::update`, using deterministic
placeholder node ids where no authenticated local identity is bound. These are
host-tested hooks rather than a claim of live hardware validation; kind-5
writeback-error production remains later work. Host gates (six pins in
`port/tests/aead_ras.rs`, plus source pins in `port/tests/aead_ras_sources.rs`)
cover the default and scalar backends; q35/booted venue evidence remains
outstanding.

## NUMA-local allocation (2026-12-23)

NUMA-local allocation is a local optimization with no wire feature bit, so
feature masks and transports that do not negotiate it are unchanged.
`port/src/numa.rs` carries the safe `NumaTopology`, PFN-range/domain-span, SLIT
and `DomainHint` representation with domain 0 fallback. x86_64 discovers ACPI
SRAT memory/processor affinity entries and optional SLIT distance matrices
(`parse_srat`/`parse_slit` in `x86_64/src/platform/q35/acpi.rs`, assembled with
MADT CPU order in `x86_64/src/smp.rs::numa_topology`; malformed/absent facts
fall back). aarch64 parses device-tree `numa-node-id` properties on memory nodes
and `/cpus/cpu@*` nodes in SMP discovery order (`aarch64/src/smp.rs::discover_numa`);
malformed or absent properties keep the single-domain path. No affinity is
inferred by slicing APIC/MPIDR bits.

`port/src/palloc.rs` keeps per-domain clean and dirty 4 KiB Roaring pools while
`active`, `managed`, pins, and 2 MiB block state stay global and authoritative
under the existing `PAGE_ALLOC` lock rank (70). `alloc_clean_in_domain` and
`alloc_block_in_domain` try the local domain first, then remote domains in
topology preference order (SLIT-distance order when present) before invoking
eviction or returning `OutOfSpace`, so a local shortage does not cause premature
failure while remote memory is available. `free_frame` returns a frame to its
origin (home) domain's dirty pool. High-water refill, dirty-frame zeroing,
pin exclusion, eviction with `PAGE_ALLOC` released, and single-domain behavior
are preserved. A 2 MiB superpage window promotes only when all 512 frames belong
to one domain; demotion returns frames to their origin domain, so superpages
never span domains.

Fault placement threads `fault_domain_hint()` (the faulting CPU's local domain)
through `alloc_phys_page_for_fault_in_domain` on x86_64 and aarch64 and through
`ArchFaultCommit::fault_domain_hint`/`commit_plaintext_frame`. Only out-of-place
materialization carries the fault-local guarantee; in-place materialization
retains its staging cipher-frame placement and passes `DomainHint::NONE`, so
in-place pages are explicitly excluded. NIC-DMA/device-aware placement was not
added and remains future work. Host gates (six pins in
`port/tests/numa_test.rs`, including simulated two-domain allocation, free,
high-water/zeroing/eviction, superpage boundary, fault placement, and
single-domain fallback) cover the default and scalar backends; q35/boot-to-rio
venue evidence remains outstanding.

## BulkPage multipath (2026-12-23)

Multipath sits behind the negotiated `FEAT_MULTIPATH` feature bit (requiring
`FEAT_DATAGRAM_WINDOW` and `FEAT_SACK_NACK`). `IMPLEMENTED_FEATURES` remains
zero and default mount/server policies remain zero, so sessions and default
boot behavior that do not negotiate it are unchanged; an explicit policy
selects multipath, and only the BulkPage lane changes. Metadata and Control frames keep their primary-route behavior, and
direct TCP/loopback paths without a route table are unaffected.

`port/src/mesh_route.rs` replaces the single peer endpoint with a fixed
`RouteTable` of at most four authenticated endpoints (`MAX_ROUTES = 4`) shared
by the client (`devmnt`/`aead_loop`) and server (`exportfs`) adapters. The
outer `MeshRouteHeader` is validated only as an untrusted hint (local/peer node
ids and payload length); configured/control-plane seed endpoints come from the
route-table API, while a newly observed data-plane endpoint is admitted or
rebound only after the enclosed frame passes both inner MAC stages and existing
peer/source validation. Failed or replayed datagrams never admit or move an endpoint; a
full table may rebind only a `Failed` slot. `MeshRouteHeader.path_epoch_le` is
derived solely from the session rekey generation (`generation() as u16`);
route insertion, health transitions, failover, and endpoint movement bump the
separate local `route_epoch` and never `path_epoch_le`.

Scheduling keys affinity by `stream_id` for `Tstream`/`Rstream` or by RPC tag
otherwise (`AffinityKey`), bounded at 256 records. New independent streams/RPCs
acquire healthy routes round-robin; an existing healthy affinity stays put; a
degraded or failed affinity fails over to a healthy alternate. Frames within a
stream are never round-robined. `StreamOutstanding` (in
`port/src/chan/reliability.rs`) enforces at most one unacknowledged data frame
per stream/RPC, including failover, refusing a second frame with `StreamBusy`
before sequence assignment or sealing. Timeout/NACK retransmissions replay the
exact retained sealed inner packet on a healthy alternate route with a fresh
outer shim, while the global reliability sequence-distance, retained-byte, and
replay windows still govern every route. Per-route health (`Healthy`/`Degraded`/
`Failed`, one failure degrades and three fail), bounded RTT/base-RTO estimates
(60 s sample cap), send/receive/retransmit/failure counters, and health
transitions integrate with union soft-mount bypass and mesh replica health
without triggering session renegotiation or reclaim. There is deliberately no
metadata multipath, no reliable-ordered TCP multipath, no multiple outstanding
frames per stream, no same-stream reorder buffer, and no latency-weighted
scheduling. Host gates (five pins plus supporting integration/unit pins in
`port/tests/aead_p2_multipath.rs`, `certified_multipath.rs`, and
`mesh_route.rs`) cover the default and scalar backends; follow-up `06-23`
adds the certified `0x27` offer/policy, explicit `datagram_mesh` refusal, and
the production headers-mode UDP carrier. The recorded aarch64 HVF and x86_64
KVM live multipath gates passed twice with two authenticated routes,
round-robin/affinity, failover carrying identical sealed inner bytes, and
Metadata/Control remaining on the primary route (`06-23-SUMMARY.md`,
`06-24-EVIDENCE.md`). No TCP multipath or physical-network claim is made.

## Pager integrity manifests and recovery (2026-12-23)

Pager integrity manifests sit behind the negotiated `FEAT_PAGE_MANIFEST`
feature bit. `IMPLEMENTED_FEATURES` remains zero and default mount/server
policies remain zero, so sessions that do not negotiate it see no manifest and
behave unchanged; an explicit policy and an authority that implements
`PageManifestCapability` are both required. The manifest is the
typed advisory `EXT_PAGE_MANIFEST` bit 9: a 32-byte header (`version = 1`,
`flags = 0`, authority id, QID path/version, first page index, entry count
`1..=8`, reserved `0`, `header_len = 32`) followed by 36-byte entries
(`valid_len` `1..=4096`, `page_blake3[32]`). Its value length is `32 + 36*N`,
worst case 320 bytes and a padded 328-byte record; that worst case is included
in `Exts::encoded_len`, `wire::data_capacity_with`/`data_capacity_with_manifest`,
and the read capacity of `devmnt`, `exportfs`, and `aead_loop`, with
manifest-enabled reads capped at eight pages. `r9-9p` mirrors the codec and
320/328-byte accounting. Unrecognized advisory bits 10..=15 are still skipped
after framing checks, while bit 9 is structurally validated as a typed record
and only permitted on `Rread`/`Rstream` when the feature was negotiated.

The digest is `BLAKE3(plaintext[..valid_len] || zeroes[valid_len..4096])`, so a
short authoritative page hashes its canonical zero suffix. On the export side,
`ExportVfs::page_manifest_capability()` defaults to `None`; mutable/default
`SimpleVfs` does not opt in and volatility alone never makes a file
content-addressed. `canonical_page_manifest` and `validate_response_manifest`
bind authority id, QID path/version, first page index, entry count, and
`valid_len` to the object and authenticated response; a transient short read
whose length disagrees with `authoritative_page_len` receives no manifest and
is not staged as an authoritative zero suffix. Ingress requires a matching
`PageManifestExpectation` (authority, QID/version, first page index, requested
count, aligned file offset, recovery handle) and refuses an unmanifested stage
when the mount requires a manifest.

`ds/src/aead_pager.rs` carries the digest and recovery metadata in an atomic
`PageSidecar` published under the same slot sequence word as
`SealedPageTicket` (`recovery_handle`, `file_offset`, `valid_len`,
`expected_identity`, `retry_count`). `SessionPageMaterializer` decrypts the
valid prefix, zeroes the suffix, hashes the complete 4 KiB page, compares the
32-byte digest in constant time, and only then calls the architecture commit
routine; mismatch zeroes the scratch page, returns
`PagerFaultError::MemoryIntegrityMismatch` without committing or mapping, and
quarantines the ticket/PFN (`QUARANTINED`; unchanged-ticket restage refused).
Copying ingress (`stage_verified_bulk_with_manifest`) and direct-frame ingress
(`stage_direct_page` / `receive_page_with_manifest`, wired through `aead_loop`)
use the same sidecar rules. Clean restage resets `retry_count`; a
retiring-generation mismatch during the rekey drain quarantines the bad slot,
clears every other still-sealed slot of that generation with frame release,
fails the session closed with retiring-generation key scrub, and returns
`MemoryIntegrityMismatch` without an in-drain network refetch or recovery
queue entry.

Architecture fault handlers preserve `bulkpage: MemoryIntegrityMismatch` and
enter `FaultContextGuard`; no network RPC runs in trap context. A mismatch
queues a bounded recovery job, parks the process, and relies on the pager
recovery worker (`ensure_recovery_worker` at exec, `kproc` worker) to call an
installed `PageRefetcher` outside trap context, restage a verified fresh page
with a reset retry count, and wake the process; retries are bounded at three
attempts and exhaustion fails closed. `devmnt::refetch_recovery_page` refuses
trap context, verifies the authoritative length and digest, and rejects short
replies. Honest limits: the mount-specific `PageRefetcher` registration hook
is policy integration rather than installed automatically (host tests install
a provider), architecture recovery fails closed with
`MemoryIntegrityMismatch` when no provider is installed, and direct-frame
manifest integration is via the `aead_loop`/`pager_bridge` APIs. Migration,
sparse-zero, and LZ4 paths are explicitly unchanged and outside this scope.
Host gates (seven pins plus the scope pin in `port/tests/aead_p4a_pager.rs`)
cover the default and scalar backends; q35/boot-to-rio venue evidence remains
outstanding.

## Lease correctness and durable sync (2026-12-23)

Lease correctness and durable sync sit behind the negotiated
`FEAT_BURST_FENCED_WRITES` feature bit. `IMPLEMENTED_FEATURES` remains zero and
default mount/server policies remain zero, so sessions that do not negotiate it
exchange no fenced writes, fence TLV, or sync opcode and synchronous writes
stay on the existing path; an explicit policy selects the feature. The new wire surface is
the mandatory `EXT_LEASE_FENCE` bit 7 (12-byte value `client_id_le[4]` +
`lease_generation_le[8]`, 16-byte padded record with msize accounting) and
`Tsync`/`Rsync` (144/145) on Metadata with ordinary client tags, an 8-byte
`lease_generation_le[8]` request body, and an empty reply. Bit 7 is a known
mandatory bit in this revision; older peers fail closed on it, and new peers
require the negotiated feature for both the fence record and sync opcodes.
`r9-9p` mirrors the codecs, exact lengths, ordinary-tag/feature gating, and
lease-fence/sync validation hooks.

On the server, `port/src/lease.rs` now implements real exclusive-write grants,
revocation, and exclusive-owner downgrade to shared read: conflicting access
produces a revoke plan carrying tag, QID, lease generation, target mode, and
block range, and the table tracks the pending requester/targets with a
five-second `LEASE_ACK_TIMEOUT_MS` deadline. Successful grants bump the
generation and propagate nonzero `lease_generation` plus `granted_mode` (`1`
SharedRead, `2` ExclusiveWrite) through `EXT_QID_VOLATILITY`; `devmnt` records
the class, generation, mode, and owner per fid and uses that generation for
fences and `Tsync`. `Rlease_ack` validation checks pending tag/kind, QID,
generation, target, and status (only status 0 accepted; unknown/kind-mismatched
tags never retire; QID/generation mismatches stay pending; invalid status
never mutates lease state). A timeout fences only the silent client ids, bumps
the generation, unblocks the requester, rejects late writes from the old
generation as stale, and ignores late ACKs. Dirty tracking uses a bounded
merging `DirtyRangeSet` (up to 1024 disjoint ranges) and `LeaseCache` dirty
ranges with `quiesce_writes`/resume around complete snapshots; `Volatility`
barriers wait for pending writers and only clear dirty ranges on durable
success. Fenced writes/Tsync validate `client_id` against the authenticated
pooled-client context and fid owner: stale/below-current is rejected as stale,
above-current as invalid, mismatched client/owner or non-exclusive write as
permission denied, and a missing fence as `lease fence required`.

`Tsync` is a whole-FID Metadata operation. The client `Mnt::sync`/`sync_fid`
quiesces and drains dirty ranges, sends `Tsync` with the fid/revoke lease
generation, accepts only a matching-tag empty `Rsync`, and clears dirty/sticky
state only after success. The server `handle_tsync` validates handle, owner,
generation, and fence, then calls `ExportVfs::sync`; only `Ok(())` produces
`Rsync` (Durable Commit), while hook failure or the default
`exportfs: sync unsupported` returns `Rerror`. This keeps the four tiers
distinct: Transport ACK, Remote Write Completion, Authoritative Commit, and
Durable Commit. Under the feature, a dirty close or a close with a sticky
writeback error runs the drain + `Tsync` barrier before `Tclunk`; failure
emits no wire `Tclunk` and retains the local handle and dirty/sticky state. A
revoke barrier similarly drains plus `Tsync` before `Rlease_ack`; failure sets
the sticky writeback error, retains dirty ranges, publishes RAS kind-5
telemetry through `publish_writeback_error` (critical, non-process-specific),
and emits no success `Rlease_ack`, leaving the server timeout to fence the
stale generation. Success clears drained dirty ranges and emits status 0 only
after `Rsync`. The loop server's `LoopVfs::sync` is wired through the same
hook contract.

This layer does not implement the NVMe burst journal, `MNT_BURST_BUFFER`
journal-committed synthetic `Rwrite`, asynchronous local completion/drain
worker, or persistent crash recovery/quarantine interface; those are the next
layer below. Synchronous writes remain the synchronous `Twrite`/`Tstream`
path with fence validation, and the failed-close retention is of local
in-memory handle/dirty state, not a persistent journal. Host gates (five
pins in `port/tests/aead_p5a_lease.rs`) cover the default and scalar
backends; q35/boot-to-rio venue evidence remains outstanding.

## NVMe burst journal and asynchronous drain (2026-12-23)

The burst journal sits behind the negotiated `FEAT_BURST_FENCED_WRITES`
feature bit plus an explicit programmatic mount policy: `MNT_BURST_BUFFER`
(`0x0080`, set with `Mnt::set_mount_flags`) and an attached `BurstBuffer` via
`Mnt::attach_burst_buffer` / `enable_burst_buffer`. `IMPLEMENTED_FEATURES` and
default policies stay zero; without the feature, flag, attached journal, and a
valid Leased ExclusiveWrite lease (correct bound `client_id`, nonzero
generation), writes stay on the synchronous path. The bit is not yet parsed
from `namec` `mount(2)` flags.

`port/src/burst.rs` (new, `#![forbid(unsafe_code)]`) implements the versioned
persistent block journal over a safe `BurstBlockDev`. Blocks 0 and 1 hold
alternating checksummed superblocks (`R9BSUP01`, version 1) with monotonic
`super_seq` and the persisted recovery watermark. Data slots are two 4 KiB
blocks (8 KiB); each record (`R9BREC01`, version 1) has a 128-byte header with
sequence number, `client_id` + lease generation, qid path, byte offset/length,
32-byte BLAKE3 payload checksum, and an atomic commit marker, followed by up
to 8064 payload bytes. Append writes the uncommitted body, calls explicit
device `flush`, then writes the committed marker with `fua = true`; local
success is returned only after both succeed. `SwapBlockDev::flush` and
`write_block_fua` propagate durability to devices: `#S` now issues
virtio-blk `VIRTIO_BLK_T_FLUSH` and implements FUA as write-then-flush (and
still owns no journal/commit/watermark semantics), while the synchronous NVMe
driver exposes `NvmeController::write_fua` using `RW_FUA` alongside its
existing `flush`. Devices lacking flush support return `Unsupported`.

Under burst mode, `Mnt::write` checks the local lease (Leased + ExclusiveWrite
+ bound owner + nonzero generation, rejecting invalidated leases) and journals
application data, returning local `Rwrite` success only after persistent local
commit. That success means journal-committed local success, not remote
completion or Durable Commit; the four tiers (Transport ACK, Remote Write
Completion, Authoritative Commit, Durable Commit) remain distinct. In this
landing the local-journal path covers `Mnt::write` (`Twrite`); `Tstream`
writes remain synchronous. The journal preserves overlapping-write order by
sequence, drains in bounded batches (default 8 records / 32 KiB) that never
mix client/generation identity or qid path, sends each record with its recorded
fence, and bounds capacity by configured record/byte limits and physical slots;
overload returns `burst journal full` backpressure before any media write.
Revocation barriers enter a bounded priority queue (default 16) serviced ahead
of ordinary batches. `kproc::spawn_burst_drain_worker` creates the
"burst-drain" worker (`port::burst::burst_drain_worker_entry`), which steps
registered drain targets; ordinary RPCs and the callback pump do not wait on
it.

`BurstBuffer::open` scans both superblocks and every slot after a crash:
valid checksummed committed records above the persisted watermark with the
right slot are recovered in sequence order for idempotent drain; uncommitted
marker-zero records are ignored/counted, torn/corrupt records and invalid
metadata are rejected/counted, and records at or below the watermark are
skipped. Valid committed records are never silently abandoned, and replay
never happens over a newer writer. Drain writes plus `Tsync`/`Rsync` establish
remote Durable Commit; only the contiguous durable prefix is marked durable,
with the new watermark persisted via FUA before entries/slots are reclaimed.
Drain/Tsync failures set a sticky writeback error on the fid, publish RAS
kind-5 telemetry, and retain journal contents. A dirty close, sticky-error
close, or fid with pending/quarantined journal records runs the drain + `Tsync`
barrier before `Tclunk`; on barrier failure no wire `Tclunk` is emitted and
the local handle, dirty/sticky state, and journal are retained. A revoke
barrier drains plus completes `Tsync` before emitting `Rlease_ack` status 0;
on failure or timeout it never emits a success ACK, quarantines undrained
ranges, invalidates the local lease, sets sticky error, and publishes RAS
kind-5, leaving the server timeout to fence the stale generation. Offline lease
loss likewise quarantines undrained ranges.

Quarantined ranges expose sequence, qid path, client id, lease generation,
offset/length, and error only through the privileged `RecoveryInterface`
(`Mnt::burst_recovery_interface`) with a `RecoveryAuthority`; `replay`
requires caller privilege, matching authority id and exact recorded range
identity, `observed_generation == lease_generation`, and `prove_current` (the
`LeaseRecoveryAuthority` adapter also requires the lease broker's current
generation and `validate_fence` to accept the same client/generation).
Otherwise replay is refused with `Permission`, `InvalidProof`, or
`NoAuthority` and the range stays quarantined. The recovery interface is a
privileged API, not a `#` device.

Honest limits: no real hardware `#S`/NVMe power-cut venue run has been done
(venue evidence outstanding; host gates in `port/tests/aead_p5b_burst.rs` use
fault-injecting block-device models); `MNT_BURST_BUFFER` is programmatic via
`Mnt::set_mount_flags`/`attach_burst_buffer` and not yet wired through `namec`
`mount(2)` flags; recovery is API-only; the drain worker is spawned through
`kproc::spawn_burst_drain_worker`; `Tstream` writes remain synchronous;
checkpoint sharding and I/O forwarding below are separate. Host gates
(eight pins plus the vertical tracer) cover the default and scalar backends;
q35/boot-to-rio venue evidence remains outstanding.

## Rank-private checkpoint sharding (2026-12-23)

Checkpoint sharding is an explicit mount-policy mode with no wire feature bit,
opcode, or TLV. `IMPLEMENTED_FEATURES` and default policies remain zero; mounts
without checkpoint options keep the default union behavior (create on the
first eligible `MCREATE` member, no segment renaming).

`port/src/union.rs` adds `CheckpointMountConfig { run_id: u64, rank: u32,
layer_count: u32 }`, validation (`0 < layer_count <= MAX_CHECKPOINT_LAYERS
(256)`, `rank < layer_count`), and an option parser: empty or whitespace-only
options mean the default (`None`); checkpoint options accept an optional leading
`checkpoint` word followed by exactly one `run`/`run_id`, `rank`, and
`layers`/`layer_count` (decimal). Missing, duplicate, unknown, malformed, or
out-of-range words are refused cleanly. Options attach through
`Pgrp::bind_with_options` and `Pgrp::set_checkpoint_config`, and
`checkpoint_snapshot` exposes the chain, union cache, and config atomically;
`deep_copy` preserves the config. The option path is programmatic: it is not
yet wired through architecture `mount(2)` syscall flags.

Layer selection is deterministic BLAKE3 over the domain label
`r9 9p2000.aead checkpoint layer v1`, a zero separator byte, and fixed-width
little-endian `run_id`, `rank`, and `layer_count`, reduced modulo
`layer_count`. The selected target must be one of the chain's rank-private
targets (`MCREATE` members in a union, or the sole member of a single-member
mount), and the target count must equal `layer_count`; a mismatch is refused.
Segment names are prefixed `run-<run_id>-rank-<rank>-` so independent rank
layers never need same-name file merging; empty names and names containing
`/` or NUL are refused.

Checkpoint `namec` walk and create resolve only the selected rank layer:
walk uses that member (with the bounded soft-layer probe deadline when
`MNT_MESH_SOFT` is set), and create routes to it instead of the first eligible
`MCREATE` member. Directory listings keep existing union listing behavior and
may merge existing union members; ordinary file I/O stays on the selected
layer, and same-name file contents are never merged, concatenated, or
reconstructed. There is no shared-file reconstruction or byte-range
manifest here.

Creation uses one `Tcompound(Walk -> Create)` (walk/clone followed by a single
`Tcreate` mutator) and returns the created open fid plus, on extended/sealed
sessions, the created handle, `EXT_QID_VOLATILITY` lease grant, and capability
token on `Rcompound`. `exportfs` preserves compound lease acquisition and
release (including failure cleanup and clunk release), and rejects a compound
containing both `Tcreate` and `Twrite` as two mutators (`COMPOUND_EINVAL`)
before any side effect. `devmnt` adds `compound_walk_create`,
`create_then_stream`, and `create_then_write` helpers over the same contract;
file data is written only by a separate `Tstream` or `Twrite` on the returned
fid/handle.

A selected active layer already marked degraded returns a clean error
(`checkpoint: selected layer degraded`) on checkpoint walk and create; a
soft-mount deadline on the selected layer marks it degraded and also fails
closed. The rank's active output is never silently relocated to another
member, even when other layers are healthy. Host gates
(`port/tests/aead_p6a_sharding.rs`, four pins) cover the default and scalar
backends. Honest limits: the mount options are not yet wired through
architecture `mount(2)` syscall flags; host tests use an in-process
multi-target harness; a real multi-QEMU venue run is outstanding. Shared-file
reconstruction remains future work.

## I/O forwarding aggregation (2026-12-23)

I/O forwarding lives in `port/src/forward.rs` (`#[forbid(unsafe_code)]`) with
additive default hooks on `ExportVfs` (`on_lease_fence`, `sync_fenced`). It
adds no wire opcode, TLV, or feature bit; it reuses negotiated
`FEAT_BURST_FENCED_WRITES` (with `IMPLEMENTED_FEATURES` and default policies
still zero) and requires explicit proxy construction over an authenticated
upstream session. `exportfs` invokes `on_lease_fence` after a
validated fenced `Twrite` or non-empty `Tstream` data and calls `sync_fenced`
for `Tsync`; existing VFS implementations fall through to `sync`.

`UpstreamExportClient` drives a real sealed client `Session` against an
upstream `ExportSession` over an `UpstreamLink` boundary. Construction binds
one authenticated `ForwardIdentity` (`principal_uid`, `peer_node`,
`cap_token`, `client_id`) and refuses unauthenticated transport/session/peer
identities, anonymous principals, zero capability tokens, foreign
principal/peer/capability bindings, mismatched pooled client ids, and
upstream sessions without negotiated `FEAT_BURST_FENCED_WRITES`. Named
upstream replies (`Rattach`/`Rwalk`/`Ropen`/`Rcreate`) must carry the proxy's
`EXT_CAP_TOKEN`; mismatches are refused. Writes carry explicit
`EXT_LEASE_FENCE`; `Tsync` carries the whole-FID generation and accepts only
`Rsync`; upstream fence errors map to stable proxy errors. `ForwardVfs` is
built only for an exact identity match with its upstream adapter and owns its
own queue; a foreign lease client or capability cannot enqueue into another
principal's proxy.

`ForwardQueue` bounds retained records (default 64), retained payload bytes
(default 256 KiB), revoke barriers (default 16), batch records (default 8),
and batch bytes (default 32 KiB); forwarded-unconfirmed records stay counted
until Durable Commit. Exhaustion returns clean backpressure (`forwarding:
queue full` / `forwarding: revoke queue full`) before any upstream write, and
writes quiesced by a revoke barrier return `forwarding: write quiesced for
revoke`. `ForwardVfs::step` is the deterministic worker step: it services a
pending revoke barrier first, otherwise forms the next FIFO batch of
same-identity, same-lease, same-qid records in queue order. Only immediately
adjacent exact non-overlapping ranges within the upstream fenced-write payload
limit coalesce; overlapping writes never coalesce and are never reordered; a
single oversized record forms its own batch for progress.

The four durability tiers stay distinct: a queued proxy `Rwrite` is
`TransportAck` (proxy queue acceptance) only; a successful forwarded batch is
`RemoteWriteCompletion`; the proxy never claims `AuthoritativeCommit`; and
`Tsync`/`sync_lease`/`sync_fenced` are `DurableCommit` only after the queue
drains and upstream `ExportVfs::sync` succeeds (`Rsync`). Upstream write,
short-write, or sync failures set a sticky error, retain unconfirmed records,
return `Rerror` instead of false success, and block new forwards; only a later
successful upstream Durable Commit clears a non-fatal sticky error. Fatal
fence failures (stale/invalid generation, permission/fenced, missing fence)
are sticky-fatal and quarantine matching qid/lease records. A failed revoke
barrier emits no acknowledgement and stays pending for retry; a successful
barrier drains matching records, completes `Tsync`/`Rsync`, reclaims matching
forwarded records, and marks the generation revoked.

`ForwardVfs` validates lease identity/generation against its bound/invalidated
state and an optional `LeaseBroker` before enqueue, forward, barrier, or sync;
stale/below-current and mismatched client/generation are rejected and never
forwarded upstream. `note_revoke` quiesces writes for the revoked qid/lease and
queues the drain+sync priority barrier; `invalidate_lease` quarantines queued
records and marks the generation invalidated. `export_state`/`restore`
preserve authenticated identity, queue order, lease fences, revocations,
invalidated generations, quarantine, open paths/modes, and sticky state across
an in-process proxy restart; surviving unconfirmed records without an explicit
sticky error become `forwarding: proxy restarted before durable commit`.
`reconnect` accepts only a fresh authenticated upstream adapter for the same
identity, reattaches known paths/open modes with qid checks, resets forwarded
flags for in-order replay, and records `forwarding: upstream reconnect before
durable commit` until a fresh upstream Durable Commit succeeds. Replayed
records keep their original lease fence and never bypass revocation.

Host gates (`port/tests/aead_p6c_forward.rs`, five pins plus supporting
vertical tracer, revoke-barrier, and restart/reconnect pins) drive the real
sealed `Session` and `ExportSession` boundaries in-process and cover the
default and scalar backends. Honest limits: there is no real two-node
forwarding venue, no on-wire proxy-process crash/restart test (the
restart/reconnect pins are in-process), and venue evidence is outstanding; I/O
forwarding adds no shared-file reconstruction, no metadata multipath, no
asynchronous pager prefetch, and no fake asynchronous success.

## Orange Pi 5 Pro accelerator scaffolding (2026-12-23)

This scaffolding adds firmware packaging and read-only discovery only; it does
not initialize Mali, VOP2, HDMI, DP, LT8711UXD, or the NPU, and claims no
hardware success. The six accelerator drivers/features (`drv-mali`,
`drv-vop2`, `drv-rockchip-hdmi`, `drv-rockchip-dp`, `drv-lt8711uxd`,
`drv-rknn`) are independent Cargo features with matching default-off Nix
driver keys. None joins a board or `all-drivers` bundle before its phase gate
passes, and SimpleFB remains the default fallback. An all-off Orange Pi build
keeps SimpleFB and omits the accelerator drivers from the ELF.

The driver registry is capability-tagged (`AcceleratorKind`, capability bits,
and descriptors) rather than another hard-coded native backend beside V3D.
Mali capabilities cover render/compute/DMA/fence/texture/display/present; NPU
capabilities cover compute/DMA/model/tensor/fence only.

Firmware packaging provides `arm/mali/arch10.8/mali_csffw.bin` with a pinned
SHA-256 and the Arm EULA (`LICENCE.mali_csffw`). No `libmali` or `librknnrt`
is packaged without a separate owner/license decision. The firmware is not
loaded or validated by this scaffolding.

FDT inventory parses the Mali, VOP2, HDMI QP, DP, LT8711UXD (when described),
and three RKNN core nodes and resolves clocks, resets, power domains, IOMMUs,
and IRQs from phandles without MMIO access or hardware enablement. Its Orange
Pi boot logging is compiled under the accelerator features only; the
scaffolding does not map accelerator MMIO, enable clocks/resets/power/IOMMUs,
install IRQ handlers, or publish a native `#G` device.

The `#G` namespace now carries `mali` and `npu` scaffolding with owner-checked
per-context state seams (integrated after owner approval of the `port/src`
diff). `#G/npu` is compute-only: the context
nodes are `ctl`, `info`, `model`, `tensor`, `submit`, `fence`, and `stats`, and
there is no drawing, rendering, presentation, scanout, blit, `bind-gpu`, `mode`,
`edid`, or `damage` API. The NPU has no presenter or `devdraw` hook, no Venus
capsets or VirtIO packet emulation, no display endpoints in its FDT description,
and no migration format. Constructed drawing/render/present requests are
rejected by negative tests, cross-context tensor access is denied, and last
close drains device-owned work before release. Physical Orange Pi 5 Pro
evidence remains pending and is tracked in
[`docs/orangepi5pro-gpu-npu/VERIFICATION.md`](docs/orangepi5pro-gpu-npu/VERIFICATION.md);
host mocks do not establish hardware completion.

## Orange Pi 5 Pro accelerator driver cores and composition (host-side, 2026-12-23)

This work adds portable driver cores, host tests, and fail-closed platform
glue; all accelerator features remain default-off and SimpleFB remains the
fallback. No physical Orange Pi 5 Pro validation has been recorded.

- **Display timing and scanout:** EDID/CTA-861 parsing selects 1080p60 with 1440p/4K TMDS entries;
  VOP2 VP0 linear XRGB8888 timing/double-buffered atomic flips/vblank/software
  cursor; Rockchip HDMI QP DDC/HPD debounce/HDPTX TMDS PHY; RK3588 display
  CRU/PMU/reset helper and multi-page below-DMA-limit scanout buffers with
  cache sync. The Orange Pi probe is fail-closed and swaps the `#i` hook only
  after a complete successful bring-up.
- **Mali and presenter:** Mali CSF firmware validation (pinned size/SHA-256 and header), GPU
  MMU/BO lifetime, CSF queues/ring/doorbell/timeline/fault-reset-recreation,
  Valhall descriptor/CSF stream encoding, and an `r9-gpui` `MaliPresenter` with
  namespace transport. Orange Pi GPU PD/clock/reset helpers and platform glue
  publish a `MaliBackend` only after firmware validation; no boot firmware
  source is provisioned yet, so `init` fails closed preserving SimpleFB.
- **Composition and dma-buf ownership:** dma-buf-style ownership (`drivers::display::dmabuf`) with linear
  XRGB8888 only, per-device opaque mappings, out/release fences and cache sync;
  present queue (`display::present`) with double/triple buffering, GPU-fence
  gated flips, damage coalescing, software cursor and CPU recovery; rio layered
  composition (occlusion, sweep, resize, damage coalescing, cursor) and Mali
  multi-target/recovery path.
- **Display outputs and bridge:** RK3588 two-lane DP TX core (AUX/I2C-over-AUX DDC, DPCD, link
  training with fallback, scrambling, video timing, HPD re-probe, DPMS,
  safe-mode recovery, dual-output coordination) and autonomous LT8711UXD
  bridge core (power hold, HPD/EDID/re-probe, no FRL/8K). Orange Pi boot holds
  the bridge power rail high on GPIO3_PC2 when `drv-lt8711uxd` is enabled.
  Platform DP0/USBDP/VP1 wiring remains hardware-pending.
- **NPU core:** Compute-only Rocket RK3588 NPU core (three rknn-core nodes + vendor
  fallback, bounded model/tensor/IOMMU ownership, submission/completion IRQ,
  timeout/reset/drain, `NpuBackend`) wired behind `drv-rknn`, plus `RknnBackend`
  in `r9-infer` with persistent tensor/model residency, stage-level submission
  and NEON/scalar fallback. `#G/npu` remains compute-only with no presenter or
  display path.

Physical evidence requirements and the remaining hardware-pending items are
tracked in [`docs/orangepi5pro-gpu-npu/VERIFICATION.md`](docs/orangepi5pro-gpu-npu/VERIFICATION.md);
host mocks do not establish hardware completion.

## Orange Pi 5 Pro native SmolLM3/Rocket contracts (2026-12-24)

The NPU model/tensor contract is explicit without claiming physical NPU
evidence. The `#G/npu` namespace now tracks cumulative model load progress and
refuses submissions containing unmapped tensors; `R9NPUOP1` remains the
high-level operation descriptor and is rejected as a Rocket register image.
Compiled Rocket images use a fixed header, explicit `(word_index, tensor_id)`
fixups, and 64-bit command words; `RocketNpu::submit_inner` resolves logical
tensor ids to mapped IOVAs and patches each command word's value field while
preserving its target/register bits, and loads are cumulative in 64-bit-word
chunks. `RknnBackend` maps its resident and scratch tensors and counts CPU-oracle
fallbacks when high-level descriptors cannot be dispatched to Rocket. Host tests
span `RknnBackend → devnpu → RocketNpu` with mocks labeled CPU oracles only.

Model loading now fails closed on malformed GGUF metadata, tensor shapes,
duplicate tensor names, and oversized layer tables. The board-only SmolLM3 Q8_0
manifest and atomic installer live under `nix/models/`; the flake exposes
`packages.<system>.r9-install-smollm3` and `apps.<system>.r9-install-smollm3`
without fetching or storing the model on the host. The installer refuses
non-Orange-Pi-5-Pro device trees, `/nix/store` destinations, and a second GGUF,
verifies the pinned size/SHA-256, writes a metadata sidecar, and atomically
renames the model to `/var/lib/r9-infer/models/SmolLM3-Q8_0.gguf`. Evidence is
in `docs/orangepi5pro-native-llm/VERIFICATION.md`; physical Orange Pi validation
remains pending.

## rio + GPUI full-scene rendering (2026-12-24)

rio and `r9-gpui` now present complete frames: retained application state ->
Layout (complete geometry, stacking, clips, hitboxes) -> Prepaint (complete
back-to-front `Scene`, text shaping through one shared `GlyphAtlas`, shared
atlas upload bookkeeping, clip intersection) -> Paint (full-target clear,
ordered render, submission, and complete flip at the backend contract).
Damage/`CompositionTracker`/`DamagePolicy` are scheduling and diagnostics only;
idle frames skip rendering and presentation.

- **Production wiring:** `rio::desktop::serve`/`Native::present` select
  V3D -> Mali -> CPU `/dev/draw`; the CPU path uses `FullScenePresenter` and the
  legacy damage presenter is reference-only (`LegacyPresenter`). `R9Window`
  publishes `bind-gpu` only for `Presentation::VenusResource`; native Mali/V3D
  flips happen once without a second `wsys` presentation.
- **CPU/VOP2:** software frames clear `Scene.background`, apply every primitive
  clip, preserve order, and upload/display the complete frame every scheduled
  frame (`SharedDisplay` has no dirty-tile upload). VOP2 copies the complete
  framebuffer into the selected back buffer on every flip (dirty hints ignored;
  per-buffer damage history removed), coalesces pending flips into the latest
  complete frame, and keeps vblank atomic flip/out-fence/release ordering.
  SimpleFB and the portable present queue copy/present complete frames.
- **Scene/atlas/backends:** `SceneBatcher` preserves back-to-front order with
  ordered consecutive-family batches, emits a full-target background draw first
  and real copy commands for pending atlas uploads. `TextPainter` and every
  presenter share a `SharedGlyphAtlas`; Mali deferred/V3D/Venus wait earlier
  frame fences before overwriting atlas storage; `MaliPresenter` waits
  display-release fences before target reuse/BO free and integrates
  `FrameSwapchain`; V3D rejects single-buffered scanout overwrite fail-closed.
  Venus wire's copy command currently lacks offsets/destination rect; staging
  offsets are recorded in `VenusFrame::upload_offsets` and exact offset copies
  await a future `r9-venus` extension.
- **Scheduling/release:** rio uses bounded `FrameScheduler` requests
  (depth 1, state-change driven; `FRAME_MS = 16` is only the GUI damage-poll
  interval), and `PresentQueue`/VOP2 coalesce/await pending flips with bounded
  queue depth and release-fence ownership.
- **Mali display:** production `MaliDisplayBackend` is not published. Orange Pi
  platform glue logs `MALI_DISPLAY_FAIL_CLOSED_REASON` and never publishes a
  display backend; namespace `wait_display_release` and display-mode open fail
  closed, so Mali falls back to software rather than claiming mock hardware
  success.
- **Explicit phases:** `r9-gpui::frame` (`FrameLayout`, `Prepaint`,
  `PrepaintFrame`, `Paint`, `FramePipeline` with observable phase log/tickets and
  hitboxes) is used by rio's `GpuiCompositor`/`RioScenePresenter`; rio's
  `frame_phases::PhaseGate` enforces the same ordering in `FullScenePresenter`,
  `V3dDesktop`/`MaliDesktop`, and records phase counts/logs.
- **Evidence:** host mocks, software framebuffers, decoded Mali jobs, V3D
  BCL/RCL and Venus command/staging packet oracles are recorded in
  `docs/rio-gpui-full-scene/VERIFICATION.md`. Physical V3D/Venus/Mali pixel and
  VOP2/HDMI vblank/scanout release evidence remains pending; host metrics are
  debug-build mock/CPU timings, not hardware refresh claims. No new unsafe code
  sites were added by this work.

## rio living window ornaments (2026-12-26)

Opt-in procedural ornaments decorate stationary native `rio` windows outside
their outer rectangles. `services.desktop.ornaments` (disabled by default;
`enable`, `dwellDelayMs`, `growthTickMs`, `defaultTheme`, `pillarLedges`,
`pillarFade`, `vineSway`) flows through the same Nix → `r9-nixcfg` →
`r9-desktop-config` → `svc/desktop.cfg` → `ResolvedDesktop` → `DesktopStyle`
path as the rest of the desktop contract. The additive v1 amendment keeps old
`desktop.cfg` fixtures byte-identical and rejects malformed/duplicate/legacy
ornament keys; see `docs/r9-desktop-customization.md` §14 and
`sys/src/lib/r9-desktop-config/CONTRACT.md`. Disabled desktops remain classic
pixel-for-pixel.

- **Core and lifecycle:** `rio/src/ornament/` owns deterministic SplitMix64
  math, bounded exterior-only clipped quad rasterization, four elapsed-time
  themes (moss/fungi/vines, pillars on screen-bottom or lower-window ledges,
  serif construction sketches, clothoid filigree with occupancy grid), and a
  retained `RioOrnamentManager` stored on `WindowedDesktop`. Reconciliation
  before snapshots handles add/remove, geometry, labels, visibility,
  workspace/sticky changes, restacking, pillar ledgers and `DragMode`:
  movement/resize/sweep sheds art immediately and restarts dwell when settled;
  focus/content/cursor/restack preserve state unless a pillar ledge changes.
  `growthTickMs` only samples retained state; themes use elapsed `u64` time with
  a 2000 ms / 16-quantum catch-up bound and never use a zero timestamp.
- **Scheduling and rendering:** the ornament deadline joins the native event
  loop's earliest-deadline wait; only an actual ordered-quad revision change
  schedules one depth-one complete frame. Static mature ornaments without sway
  retain no ornament-owned deadline (no claim of zero unrelated process
  wakeups); eligible swaying moss vines are intentionally periodic. Per window,
  cached `OrnamentQuad`s paint after optional shadow and before border/body/GUI/
  terminal inside every back-to-front slice. CPU (`FullScenePresenter` /
  `SceneRenderer`) and V3D/Mali (`V3dDesktop` complete `Scene`) consume the same
  ordered clipped quads; CPU composition and the r9-gpui host oracle use
  canonical `+127` rounded straight-alpha source-over. Ornament visual revision
  is part of `SceneSnapshot`, invalidates stale V3D/Mali pointer-only base reuse
  and still requires one complete render/present per scheduled frame; idle
  frames do nothing. No path primitive, ornament atlas, input hitbox or client
  coordinate change exists.
- **Configuration and resources:** live activation (neutral pointer, no modal
  gesture) clears on disable, starts a new dwell on theme changes, rebuilds
  pillars at the activation timestamp on ledge/fade changes, preserves
  generator progress while resetting the sample clock on dwell/cadence changes,
  and refreshes sway quads/deadlines only on visible pixel change. Fixed
  constants bound 32 ornamented windows, 2 MiB per-window generator memory,
  8 MiB total, 2 MiB aggregate occupancy grids (1 MiB/window), points/quads/
  tendrils/columns/plates/arrays and a fixed coalesced 32-entry diagnostic
  table. One deterministic back-to-front admission pass sheds only the affected
  ornament without partial output or timer retry; resource-shed windows hold no
  generator or deadline and are reconsidered only on membership/resource change.
  The original prototype in `docs/rio-living-window-ornaments/ornament-reference.md`
  remains subordinate design history.
- **Evidence:** host tests (H) cover config/wire/Nix parity, lifecycle,
  scheduler, full-frame CPU oracle equality and V3D/Mali mock scene/software-
  oracle parity; sustained-load metrics and symmetric QEMU gate evidence are
  recorded in `docs/rio-living-window-ornaments/VERIFICATION.md`. Physical
  Orange Pi CPU/VOP2 and Mali (fail-closed without a real display backend)
  gates remain pending; V3D physical validation is scope-pending because
  Raspberry Pi hardware is out of project scope (RK3588S has no VideoCore/V3D
  path). No new unsafe code sites were added.


## Mesh identity, discovery, transport, and authorization

The canonical pre-beta mesh has one production implementation. The discovery
beacon, identity certificate/credential/CRL, authorization policy, membership
views, CPU clone reply, Roads activation, migration identity, and telemetry are
independent protocol namespaces, not versions of one general mesh protocol.
Retired and interim encodings, selectors, and masks are rejected without a dual
decoder, fallback, or conversion; deployed pre-beta state must be
re-provisioned from empty state.

Exact bytes, operator workflows, and venue boundaries live in the topic pages:
[identity and credential formats](docs/mesh/identity-and-credential-formats.md),
[discovery and enrollment](docs/mesh/discovery-and-enrollment.md),
[domains and domctl](docs/mesh/domains-and-domctl.md),
[RBAC and quotas](docs/mesh/rbac-and-quotas.md),
[CPU service](docs/mesh/cpu-service.md),
[Roads](docs/mesh/roads.md),
[9P2000.aead](docs/protocols/9p2000-aead.md),
[live process migration](docs/architecture/live-process-migration.md), and
[security architecture](docs/architecture/security.md).

### Identity and credentials

Identity values are full width: nonzero 64-bit `Uid` and `Serial`, 64-bit `Gid`
including zero and values above `u32::MAX`, nonzero 16-bit `KeyId`, 16-byte
`IssuerId`, 16-byte `Domain` (`BLAKE3_128("r9 mesh authdom" || domain_name)`),
16-byte `NodeId` (`BLAKE3_128("r9 mesh node id" || static_x25519_pub)`;
authority dual-key binding `BLAKE3_128("r9 mesh auth key" || x25519_pub ||
ed25519_pub)`), and 40-byte `CertificateRef = (domain, issuer_id, serial)`.
`IdSet64` sets use the canonical bounded `R9IDSET\0` frame (32-byte header,
8-byte bucket and container headers, canonical array/run/bitmap container
chosen by encoded size); a membership or credential set is limited to 65,536
bytes, 2,048 buckets, 4,096 containers, 1,048,576 members and 704 KiB charge.
Decoders require exact canonical frames and charged budgets; there is no
portable-Roaring or mask substitution.

The fixed 256-byte `R9MC` certificate signs bytes `0..192` with strict Ed25519
under `r9 mesh cert\0` (192-byte TBS, 64-byte signature). Byte 4 is reserved
zero; role flags are `NODE=1`, `NODE|USER=3`, `AUTHORITY=4`; fields include
issuer/subject KID, validity epochs, zero reserved bytes, 16-byte domain and
issuer ID, full-width serial, subject UID, node ID, static X25519 key, group
commitment `BLAKE3("r9 mesh groups\0" || domain || exact R9IDSET\0 frame)`, and
at bytes `144..176` the issuer-signed Ed25519 beacon signing key for leaf roles
(authority certificates instead place delegated issuer ID and subject Ed25519
key at `144..192` and are chain parents only). A `R9CRED\0\0` credential has a
16-byte header (magic, total, count 1 or 2, reserved zero) followed by `count`
pairs of `R9MC[256] || R9IDSET\0 frame`: direct `304..65,808` bytes, delegated
`592..131,600`. Verification uses an independently pinned root, leaf and
optional parent signatures/full references, validity epoch/floor, group
ceiling, named UID revocation and X25519/peer binding; the bundled set is the
granted set, and local policy, projection or foreign serving may narrow it to
an effective set committed under the policy domain.

The signed `R9US` user directory is Plan 9 `users` text with a detached
160-byte header (two reserved version bytes zero, root KID, sequence, domain,
issuer ID, body length, body digest, and 64-byte signature under
`r9 mesh users sig\0`). Body limits are 1 MiB, 65,536 rows and 4,096 bytes per
line; names are labels, not authorization. `R9CRL\0\0\0` is a 176-byte header
with a 112-byte signed prefix under `r9 mesh crl\0`, total max `16,842,928`
bytes, one canonical UID set and issuer-sorted nonempty serial sets (at most
4,096 issuers). One epoch is 86,400 seconds; a list is fresh through its signed
epoch plus two epochs (48 hours) and rejects missing, stale, rolled-back or
future-dated state. Revocation is namespace-qualified for
`(domain, issuer_id, serial)` leaves and optional parents and `(domain, uid)`
named users; equal serials under different issuers are independent. Freshness,
sequence floors and publication-time checks are centralized in `crypto::crl`.

Factotum generates independent X25519 (`!priv`) and Ed25519 (`!sign`) seeds from
its CSPRNG for `key proto=mesh_id`; public attributes are `pub=` and `sign=`, and
control listings show only masked private attributes. The only persistent copy
is a protected `R9VAULT\0` vault (53-byte header, KDF id 1 Argon2id, labels
`r9 vault\0`, `r9 vault encryption\0`, `r9 vault authentication\0`, ChaCha20
ciphertext at most 65,536 bytes and a 32-byte keyed-BLAKE3 tag; sealed size
85..65,621 bytes) holding one `key proto=mesh_id` line with `cred=<digest>`,
`!priv=` and `!sign=`. The companion file is named by the lowercase hex BLAKE3
digest of the exact canonical `R9CRED\0\0` credential; unlock verifies the
digest, chain, pinned root, fresh CRL, epoch, principal and leaf reference
before replacing an existing identity, and provisioning writes the companion
before the atomic vault rename. Seeds never enter Nix, argv, logs, public
companions, enrollment files or RPC replies, and transient copies are zeroized.
`R9LOGIN\0` is the 128-byte-header login block (credential, leaf/user fields,
SID, effective-set commitment, policy domain; 464..197,264 bytes).

### Enrollment and issuance

Enrollment is either offline (one exact file plus a separate verification QR)
or online (a one-time ticket/claim service); private keys always stay local.
`R9ENROL\0` has a 96-byte header holding flags, root KID/epoch, PoP TTL, user and
gateway credential lengths, domain, root issuer and root Ed25519 key, followed
by the user credential, node-only gateway credential and optional 32-byte
wrapped PSK (never a plaintext PSK); its range is 704..263,328 bytes. `R9QR\0`
is a bounded QR payload (five-byte magic plus kind `1` online / `2` offline,
root pin, `s8` domain/gateway/endpoint fields, and short online or offline
body) of at most 491 raw bytes, rendered as the exact `r9enroll://` prefix plus
unpadded base64url up to 666 bytes; the six-digit SAS is a keyed-BLAKE3 check
over the exact QR bytes compared out of band. Offline kind 2 commits to the file
length and `BLAKE3("r9 enrollment file\0" || exact_file)`. Online claims use the
fixed 80-byte request `ticket_id[16] || static_x25519_pub[32] || claim_mac[32]`
to `/mnt/enroll/claim`, then the 100-byte `R9POP\0\0\0` confirmation to `/pop`
(`r9 pop confirm\0`); beacon signing keys use a separate 148-byte proof under
`r9 mesh beacon key pop\0`. Issuance approvals sign under
`r9 host issuance approval\0`; the durable issuer ledger is `R9ISSU\0\0`
(52-byte header, 34-byte KID/key entries, 32-byte digest; max 2,228,274 bytes).
Publication streams use `R9PAIR\0\0`, `R9LIST\0\0`, `R9WIT\0\0\0` and the fixed
407-byte `R9ACK\0\0\0` witness receipt under an independent witness key
(`r9 publication witness\0`, pin-history digest `r9 publication pins\0`);
durable claims use `R9CLAIM\0`, expiry routes/batches `R9EXPR\0\0`
(140..98,420 bytes), and `R9US` directory proofs bind the policy's directory
block. Production commands are `meshsetup create|show|invite|verify|activate|join`,
`domctl invite offline|ticket`, `enrollsrv serve`, `auth/enroll`,
`auth/crlsync`, `r9term-desktop enroll --name <profile>` and
`connect --name <profile>`. Guided setup keeps the authority key on the Pi, a
joined node has no local `ca.key`, and reactivation never rotates keys. Desktop
profiles store `client.key` (`0600`), an `enrollment` text file with canonical
fields and digest-named `R9CRED\0\0` companions in `0700` directories; Android
keeps canonical SharedPreferences keys, `r9_profile` restriction keys and
Keystore-wrapped private keys. Ledger, publication, vault and claim state fail
closed on corruption or rollback and are never silently reset.

### Service discovery

`MeshBeacon` is the only beacon type and `R9BEACON` its only frame encoding. It
is a bounded variable-length signed frame: a fixed 136-byte header (epoch,
strictly increasing per-`(domain,node_id)` nonce, node ID, domain, printable
class/instance, issuer ID, full-width serial, signed hop limit, address family
`4`/`6`/`9`, port, 16-byte address, total `frame_bytes`, six zero reserved
bytes), exactly one present canonical `R9IDSET\0` `req_groups` frame, and a
64-byte Ed25519 signature over bytes `0..frame_bytes-64` under
`r9 mesh beacon sig\0`. Frames are 232..1,184 bytes; `req_groups` is 32..984
bytes under limits `(bytes 984, buckets 52, containers 94, members 1,048,576,
charge 16,384)`, with minimum TBS 168 and maximum TBS 1,120 bytes. The beacon
carries only the complete leaf certificate reference and node ID, never a
public key: the signing key is the issuer-signed Ed25519 key in verified
`R9MC` bytes `144..176`, so there is no unbound key or X25519-to-Ed25519
derivation.

Factotum's `proto=mesh_beacon_sign dom=<domain>` validates one canonical TBS,
requires exactly one enabled certified `mesh_id` matching its leaf
reference/node ID and stored `!sign`, re-verifies local chain/root/fresh
CRL/epoch, and returns a signature; `proto=mesh_beacon_verify dom=<domain>`
requires the independently configured domain, exact stored canonical
credential, pinned root/history, fresh CRL, both full references and named UID,
and answers `ok`, `revoked` or `bad`. Fresh CRL admission rechecks every cached
peer and prunes/closes failed ones; key rotation reserves a new serial with a
beacon-key PoP, and a credential/reference change requires a fresh Noise
ceremony (endpoint roaming may rebind only the mount). `req_groups` is signed
service metadata and the empty 32-byte frame means no requirement; discovery's
pre-filter passes when `req_groups` is empty or a full-width subset of the
caller's granted/effective groups, never a mask, and passing is not service
authorization. `beacon` derives identity from the verified credential
(repeatable decimal `-g` or canonical `--req-groups` hex, default
`gpu:compute` port 564, hop limit 4, domain `mesh`) and sends to IPv6
link-local `[ff02::9:9]!9999`, IPv4 `239.9.9.9!9999`, site-local
`[ff05::9:9]!9999` and writable `/net/mesh/*/data`; `discover` derives its
node, domain and granted set from the verified local credential (no CLI group
mask) and takes `-d domain -m mount_id -p port -f factotum_rpc --profile
profile` plus health overrides. At `meshscale=1`, emission is every 5 s,
unhealthy silence 30 s and dead 330 s; a newer signed beacon at a changed
address triggers `rebind <mount_id> <fd>` (a transport rebind for the same
credential); dead or revoked peers prune `/srv` and `/n/dom` entries and
zeroize grants. UDP receive buffers are 1,237 bytes (`52 + 1,184 + 1`) and
overlay receive buffers 1,224 (`40 + 1,184`); relays deduplicate
`(domain,node_id,nonce)` in a 60 s/meshscale cache of at most 16,384 keys and
re-emit the exact signed frame bytes; the 40-byte outer `MeshRouteHeader`
decrements only its own hop count. Service projection is
`/srv/<node>_<class>_<instance>` and
`/n/dom/<dom>/services/<class>/<instance>/<node>` plus `.status`; metadata
fields are `node=`, `domain=`, `issuer=`, `serial=`, optional
`parent_issuer=`/`parent_serial=`, `cred=`, `req_groups=`, `endpoint=` and
`status=`. `migctl` descriptors use the same full-width fields and subset
predicate.

### Noise, grants, and transport

One canonical Noise profile is `Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3` with
prologue `9P2000.aead/factotum`; `psk2` is Noise notation, not a mesh version.
Msg1 is `144 + credential` bytes (448..131,744), carrying an ephemeral key,
encrypted initiator static key and 16-byte sealed metadata plus the exact
`R9CRED\0\0` bytes; Msg2 is `64 + grant` (240..65,744); ClientDone and the
shared Factotum result are exactly 80 bytes (`session_secret ||
capability_token || peer_node_id`); ServerDone is `80 + grant + credential`
(560..197,360) and returns the full grant and exact peer credential so live
revocation keeps parent identity. `R9GRANT\0` is a 144-byte prefix followed by
one canonical effective `R9IDSET\0` frame (176..65,680 bytes) binding origin
domain, leaf reference, UID, policy domain, server epoch, effective commitment
and a nonzero capability token derived with keyed BLAKE3 over
`r9 mesh grant\0` and the transcript/credential context; the shared token must
equal the grant token. Factotum uses
`start proto=noise_ik role=client|server profile=<name>` with segmented
`part `/`ok part ` RPCs (4,096-byte boundary, 4,000-byte payload, exact
progressing offsets; maximum Msg1/Msg2/ClientDone/ServerDone need 33/17/1/50
fragments). Raw terminal transport uses magic `r9mesh\0\0` with `u16`-length
names and `u32` lengths (max request 132,272, reply 65,749, refusal 259); the
9P authentication stream carries contiguous `u32 total || message` offsets, all
framing bytes enter the transcript, and incomplete state is discarded on
clunk/abort/timeout. `profile`/`--profile` selects one protected local profile;
there is no fixed-size handshake fallback or retired selector. Above
authentication, `9P2000.aead` uses 28-byte headers, 16-byte header MACs and
32-byte payload MACs with two-stage authentication, lane-separated keys, and
explicit negotiated feature bits whose default policy is zero
(`IMPLEMENTED_FEATURES = 0`); see [the 9P2000.aead reference](docs/protocols/9p2000-aead.md).

### RBAC and quotas

`R9RBAC\0\0` is the single policy image: 208-byte header, signed prefix
`0..144` under `r9 rbac hdr sig\0`, body digest
`BLAKE3("r9 rbac body\0" || raw[208..])` at `112..144`, and the 64-byte Ed25519
signature at `144..208`. It carries a full-width `u64` `policy_seq`, explicit
anonymous ceiling/role, domain and issuer, counts and arena length; limits are
image `1,048,576` bytes, arena `786,432`, cumulative referenced bytes
`2,097,152`, and cumulative `SetRef` decode budgets `16 × GROUP_LIMITS`
(`1,048,576` bytes, `32,768` buckets, `65,536` containers, `16,777,216`
members, `11,534,336` charge). Body sections in order are 48-byte providers,
24-byte claims, 24-byte scopes, 8-byte rules, 40-byte principals, 24-byte quota
profiles, 24-byte quota bindings, 18-byte projections and the IndexArena;
`SetRef` is an 8-byte `(offset:u32, length:u32)` pointing to exactly one
canonical `R9IDSET\0` frame. The arena begins with the `R9GROUP\0` directory
block binding verified `R9US` sequence/digest and signed user/group labels.
`PermMask` has 13 defined bits (`WALK`, `READ`, `WRITE`, `APPEND`, `CREATE`,
`REMOVE`, `STAT`, `WSTAT`, `EXEC`, `LEASE_READ`, `LEASE_WRITE`, `STREAM`,
`DELEGATE`); scope modes are `PosixGroupSet`, `ExplicitAcl` and
`IntersectPosix9P`. Roles form a DAG closed at compile time (grant union,
narrow, guardrail deny, direct allow/deny, final provider ceiling); principals
are explicit `User(origin_domain, uid)` rows with provider slot, mapped UID,
projected group set, explicit roles/overrides, and claims keyed by serving GID
and required set; projections map origin to serving GIDs only for foreign
providers, with no numeric coincidence or numeric anonymous/federated
sentinels. Quota profile and binding records are 24 bytes each; profiles `0`
unlimited and `1` default anonymous are mandatory, and evaluation
joins/scopes/overrides/meets in the fixed lattice order so an override cannot
escape guardrails, ceilings or the anonymous floor. Debt is keyed by the
verified full-width owner `(kind, provider_slot, uid)` and survives
quota/path/binding/policy changes; rate changes rebase debt, reservations
commit or cancel exactly once, deferred work is capped at 64 per session, and
anonymous fairness keeps at most 32 children under one parent. Policy changes
advance the full-width sequence and live-demote open handles, leases, stateless
epochs and deferred operations without reconnecting the transport; `domctl
rbac compile`/`apply` and its mutation commands edit the Nix source losslessly,
verify the directory, sign and self-check the next sequence, and publish
atomically; live servers load through
`#m/ctl rbac <policy-path> <64-hex-trust-public-key>` or
`rbac-hex <hex-policy-path> <trust-public-key>`. Nix/CLI/JSON boundaries carry
full-width IDs and `policySeq` as canonical decimal strings. CRL updates and
RBAC policy updates have separate authorities, sequences and artifacts; routine
role/quota changes never mint certificates or add CRL entries.

### Certified mount, export, CPU, and rexec sessions

`cpusrv serve` is the canonical certified CPU/import listener: it takes only
`name=value` fields (`addr`, `dom`, `service=cpu|import`, `user`, full-width
`uid`, `profile`, absolute `rpc`, `publication`, `receipt`, `witness`,
`node_digest`, `epoch_floor`, optional `root` only for import), runs under a
dedicated non-hostowner account, preflights the protected profile
(`start proto=noise_ik role=server profile=<profile>`), verifies the witnessed
`R9ACK\0\0\0` receipt and the `R9US`/`R9RBAC\0\0`/`R9CRL\0\0\0`/`R9CRED\0\0`
publication, requires `cpu_access` for CPU or `import` for imports, and
rechecks admission/receipt/CRL before effects and on each idle watch;
revocation hangs up. `cpusrv session` runs the same path on file descriptors
0/1. After canonical Noise, the sealed clone compound returns
`OK R9CPU1 sid=<sid> epoch=<epoch> nonce=<nonce>` (`R9CPU1` is an independent
clone-reply namespace); generation 1 reverses 9P roles so the CPU server drives
the client `/mnt/term` server over fresh lane keys, with `RFNOLEGACY` applied.
`cpu` and `import` are the r9 clients; `-k` requires exactly one
`profile=<name>` (or `--profile`), retired keys/flags are refused, and import
attach names must match the configured exact root under `/mnt/export` (no
arbitrary tree). `exportfs` remains the local 9P server over a pipe or an
already sealed channel. Kernel `#m/ctl` accepts canonical
`export <port> <profile> <rpc-path> <user> <uid> <epoch-floor> <publication-dir> <receipt> <witness-pubkey-file> root=<absolute-path> [mode=ro|rw] [telemetry=none|mesh]`,
`mount <port> <profile> <rpc-path> <user> <ip> <target>`, and
`rebind <id> <ip> <port>`/`rebind <id> <fd>`. `root=` is mandatory and must be
absolute, NUL-free, and split into components with no empty, `.` or `..`
element; `root=/` is the explicit whole-root case. `mode` defaults to `ro`, so
mutation requires `mode=rw`; `telemetry` defaults to `none`. Missing, duplicate,
misplaced, unknown, or extra operands are rejected before announce with no
listener or filesystem side effect. An export instance captures an immutable
`NamespaceBlueprint` of the caller-visible mount topology and per-mount
reattachment provenance (never a copied backend `Mnt` or FID); the mapped-user
worker enters mapped-user custody before reconstructing `slash`, `dot`, and a
fresh `Pgrp` from that blueprint, resolves and opens the configured root as a
directory in the reconstructed namespace, and retains the live underlying
filesystems without letting later live binds/unmounts expand the export.
`ChanVfs` is the FID-aware kernel VFS: per-export-FID open, mode, format,
offset, ORCLOSE and lease state; backend object identity `(dev, devno,
qid.path)` (excluding `qid.vers`); mount/union-aware one-component walks and
creates with MCREATE rules; checked `pwrite`; file and directory create;
remove; parsed `wstat`/rename/truncate/owner/mtime updates; stat; sync and
fenced sync; streams; and real volatility classes. `MeshNamespaceVfs` adds the
optional `telemetry=mesh` read-only, policy-gated `/net/mesh` projection;
`telemetry=none` inserts nothing and never shadows a real `/net/mesh`, and no
synthetic `#m/ctl` is exported. Every operation keeps sealed-frame/credential
validation, unified RBAC over export-relative paths, quota precharge, and
lease admission ahead of backend effects, all under mapped-user authority
(`iseve` configures the export, never bypasses filesystem permissions).
`NamespaceIndex` metadata and a `RenameGate` coordinate cross-client renames
so every affected FID path, scope, object and lease update installs atomically
before ordinary operations resume.

A single export invocation runs a persistent bounded accept loop with at most
32 active connections and backpressure before accepting more. Each connection
owns its Factotum RPC and Agent exchange, credential binding, `ExportSession`,
FIDs, VFS, sealed transport, telemetry row and guards; listener-wide state
shares only verified publication/policy state, one quota registry table per
serving `(domain, issuer_id)` with full origin identity in owner keys, one
retained `LeaseHub` per lease domain using `LeaseObjectId { dev, devno, qid_path }`,
and the bounded namespace metadata above. One rejected caller does not stop the
listener; fatal root loss, clock rollback, or trust/publication failure closes
every session. A successor publication is staged and verified before a
`Reloading` gate: admitted operations drain to the revocation linearization
point, surviving FIDs are re-evaluated under the staged policy, a write-to-read
lease downgrade is acknowledged within the bounded 5 s window or the silent
writer is fenced, CRL/quota-only successors preserve lease generations,
credential/origin/membership/effective-set changes close affected sessions, and
rollback/stale/missing/invalid successors close everything. Detached sessions
use the opaque 32-byte `EXT_RESUME_SELECTOR` (9P extension bit 10) delivered
only in authenticated `Rattach` and presented only in a fresh authenticated
rebind `Tattach`; it is distinct from the capability token, rotates on every
adoption, and requires full export/origin/mapped/leaf/parent/peer matching.
Up to 32 detached sessions are retained for 300,000 ms; adoption preserves the
same session, VFS, writable FIDs, streams, leases and debt while fencing the
old writer before any new effect. A magic-tagged `TRECLAIM(LIVE_SWAP)` batch is
rejected on a certified export session unless it carries a current
`EXT_MIGRATION_TICKET` bound to a current `domstate` migration transaction
(`06-22`, host/model evidence); unticketed/stale/wrong-node/wrong-principal/
revoked/active/ambiguous/session-mismatched batches remain rejected, the old
source is fenced before destination effects, used-FID accounting moves
atomically, lease generations stay unchanged with zero unrelated revokes, and
no raw capability token or secret service record enters the service or ticket.
`#M` remains a separate loopback test seam.

`rx` and `rexexec` are canonical protected-profile commands: `rx [-l user]
[-k profile=<name> [user=<name>]] [--] net!host command...` dials TCP 17009 by
default, and `rexexec` runs per call on fds 0/1 under the existing
`listen`/`listen1` mechanism. Admission uses raw service/aname `rexec`,
`Service::Rexec`, and required label `cpu_access` (import-only never authorizes
shell execution). `meshsession` provides the generic protected-profile raw
stream handoff (`r9mesh\0\0`, canonical Noise, maximum 33/17/1/50 fragments)
and `cpusrv` supplies the authenticated byte-session plus per-packet/idle
witnessed-publication guards. Identity is the fixed mapped service account:
witnessed `R9US`/unified policy resolves full-width `User(dom, uid)`, and the
directory user, current process account, configured account, service and
profile must agree. `rx -l` is a claim assertion only; `capuse` and Factotum
remounting are never called. Listener supervision caps active children at 32,
reaps and backpressures before accepting, and enforces a per-call handshake
watchdog; before diagnostics or authentication, server fd 2 goes to a
restricted append-only log or sink, so cleartext never enters the sealed stream
and child stderr travels only in `STDERR` records. The sealed application
records are unchanged: `CMD 1`, `STDIN 2`, `STDIN_EOF 3`, `STDOUT 4`,
`STDERR 5`, and `EXIT 6` encoded as `kind:u8 || len:u32-le || body` with a
65,536-byte individual body limit and an `EXIT` body of exactly four-byte
signed little-endian `i32`. One command runs per authenticated connection
through `newns(mapped_user)`, `RFNOLEGACY`, `/bin/rc -lc`, and `service=rx`,
with per-session child/process-group ownership, joined half-close forwarding,
exact exit propagation, no automatic reconnect or replay, and no
post-revocation output or fabricated `EXIT`. Server per-packet and idle
publication/CRL/policy guards are mandatory; the profile-only client claims no
independent CRL guard and relies on the server closing the sealed channel, or
on a guard only if its handoff supplies trusted freshness inputs. Legacy
selectors (`crl=`, `required_groups=`, `factotum_rpc=`, `$dom`, `node=`, static
keys/masks, `-e/-T/-r`, and anonymous access) are rejected before any namespace
or spawn effect, as is `capuse`. `listen` is not enabled on 17009 by default;
canonical gate fixtures are generated fresh into private run directories and
never place secrets in Nix, argv, logs, or documentation. `mount(2)`'s AEAD
mode takes `profile=<name> [dom=<domain>] [node=<node>] [aname=<path>]`, with
`profile` mandatory. `r9term-desktop` uses `--profile <name>` with
`--factotum-rpc` or `--enrolled-profile <name>`/`connect --name <profile>`;
static pinned and empty-certificate modes are removed. Roads activation
(`R9-ROADS-01`) and its service records (`R9RSVC\0\0`) are another independent
namespace; Roads federation/defederation uses canonical credentials/CRLs and
full-width explicit RBAC projections, with no canonical `roadssrv` QEMU,
minimega or physical federation run recorded. [CPU service](docs/mesh/cpu-service.md)
and [Roads](docs/mesh/roads.md) give the full command and parity boundaries.

### Identity-bearing migration

Every canonical process snapshot is `R9PSNAP\0`: a fixed 64-byte header
(magic, reserved-zero version and reserved bytes, arch, proc flags, pid,
thread count, Ureg/ns/fd/mount/identity lengths), process state and a mandatory
trailing `R9LOGIN\0` identity block, maximum `1,048,552` bytes with at most
`197,264` identity bytes. `/proc/<pid>/snap` capture fails closed with
`EANONYMOUS` when the process has no verified principal; restore rejects
missing, zero, old-format, anonymous, closed-SID, revoked or mismatched
identity blocks, and `principal::bind_migrated` requires an open SID, rejoins a
matching active session and never transfers a display reservation.
`RFNOLEGACY` is latched before namespace/descriptor replay. General
`migd --serve`/`--migrate` uses classic `9P2000` over TCP and plaintext `mem`
page writes with a session-local reclaim gate; it is a separate path from the
sealed ARM64 register-only certified `migd --send`/`--receive` `migsum` handoff,
which uses dedicated migration profiles, current policy, and a one-use
destination grant burned on attempt. The ticketed `Treclaim(LIVE_SWAP)`
lifecycle is implemented at the `domstate` record/service, `ExportSession` and
`migd` transaction/engine layer (`06-22`, host/model evidence); the production
`migd --migrate` command path still uses the separate classic transport and no
live certified migration venue pass is claimed. General migration captures and
restores identity-bearing snapshots only; anonymous or unbound migration is
rejected. See [live process migration](docs/architecture/live-process-migration.md).

### Evidence boundaries

Host suites recorded for the canonical cutover cover the identity codecs and
vectors, beacon/discovery logic, Noise/grant/transport framing, unified RBAC
codec/membership/quota evaluation, issuance, offline enrollment and guided
provisioning, `domctl`, Factotum vault/profile, desktop and Android FFI host
paths, migration wire/snapshot/reclaim, and Nix/r9-nixcfg parity, including
old-format rejection tests. The full-parity host pass additionally recorded
writable arbitrary-root export, multi-client RBAC/quota/lease/successor/rebind,
meshsession raw stream handoff, cpusrv rexec admission, nettools
`listen`/`exec`/`rexec_parity`, and nixcfg/provisioning/installer checks; exact
commands and counts are recorded on [Testing and CI](docs/development/testing-and-ci.md).
The canonical export/rexec host loopback gate also passed on 2026-12-28,
including fresh canonical fixtures, every selected suite, and the final
`ALL STAGES PASS` marker.
Those are host results; they do not demonstrate a booted guest, minimega, or
physical venue. The 2026-12-31/2027-01-01 follow-up adds deterministic
host/model targets (`port/tests/domstate_integration.rs`,
`domstate/tests/multinode.rs`), the integrated gate ledger/selftest/docs
validator (`gates/mesh/domstate-multinode.py` plus
`nix/gates/domstate-multinode-{a64,x64}.sh`), and recorded QEMU durability,
four-guest domstate, six-guest quota, multipath and stream gates. The new Rust
modules remain under their existing `#![forbid(unsafe_code)]` crate/module
boundaries (`UNSAFE-AUDIT.md`); the integrated live driver, live certified
migration, minimega, and physical venues are skipped/unclaimed and recorded
with exact evidence in `06-24-EVIDENCE.md`. The new canonical export/rexec two-guest gate
`nix run .#boot-r9-canonical-export-rexec-x64` is created but its QEMU venue is
unrun. Composed full image and acceptance flows, canonical two-guest QEMU
discovery/telemetry/export-rexec gates, x86_64 QEMU, native minimega suites,
Android Kotlin compilation and device runs, and physical Raspberry Pi/desktop
hardware runs remain pending; earlier pre-cutover QEMU runs used retired or
narrower formats and are historical, not evidence for the canonical artifacts.
Production custody/HSM and online enrollment client profile selection also
remain open or provisional where the topic pages note them; the
identity-format page notes that the `r9term-proto` enrollment test target did
not compile during the final documentation check, so enrollment claims there
rest on source/vector inspection, and Android Kotlin is not host-compiled in
the cutover record. Supporting frozen bytes and commands are recorded in the
[canonical mesh/RBAC contract](.planning/CANONICAL-MESH-RBAC-CONTRACT.md), the
[full-parity plan](.planning/CANONICAL-EXPORT-REXEC-FULL-PARITY-PLAN.md), and
the [cutover execution record](.planning/CANONICAL-MESH-RBAC-EXECUTION.md).

## Mesh telemetry, meshviz, and scoped inference (2026-12-26)

The telemetry layer is host-tested against the canonical full-width RBAC and
owner model. Decisions are recorded under `docs/mesh-telemetry/decisions/` and
golden vectors under `docs/mesh-telemetry/fixtures/`; the
[telemetry and meshviz page](docs/mesh/telemetry-and-meshviz.md) has the exact
record layouts and venue ledgers.

- **Telemetry ring and feedback (`ds/src/rate_ring.rs`, `ds/src/gcra.rs`):**
  16 cache-line-aligned 64 ms buckets use a CAS writer claim that validates the
  tick under the claim (preventing delayed-writer ABA into a recycled bucket)
  and bounded seqlock readers. Snapshots report a coherent completed window
  with warm-up and independent RX/TX active fallback, saturating totals,
  separate authenticated deadline drops vs security rejections, packed
  EWMA RTT and 16 s minimum-RTT epochs. Shared fixed-point curves cover cold
  drops, the 0.25..0.35 jitter gap without elastic borrowing, heavy floors, and
  Q8 nearest/ties-up encoding. `CachedFeedbackCell` publishes one coherent
  generation with two slots, stale-writer rejection, and stalled-refresh
  fallback. `GcraMeter` uses wide checked arithmetic, explicit oversize/zero/
  unlimited handling, reservation commit/cancel, debt rebasing, and idle reset.
- **RBAC and configuration (`sys/src/lib/r9-rbac/`, `r9-nixcfg`, Nix):**
  One unified `R9RBAC\0\0` image carries membership, role/scope rules,
  explicit principals/projections and quotas in fixed sections: 208-byte
  header, signed prefix `0..144` under `r9 rbac hdr sig\0`, body digest
  `BLAKE3("r9 rbac body\0" || raw[208..])` at `112..144`, signature at
  `144..208`, image max 1 MiB, arena 768 KiB, referenced bytes 2 MiB and the
  `R9GROUP\0` directory block. Quota profiles and bindings are fixed 24-byte
  records; there is no quota extension header. `HandlePermit.validated_policy_seq`
  and `policy_seq` are full `u64` with boundary tests across `u32::MAX` and
  `2^32`; Nix/CLI/JSON carry canonical decimal strings and the eight-byte wire
  `StatefulHandle` is unchanged. A registered positive quota fixture is
  bit-exact between Rust and real `nix eval`.
- **Strict wire and quota meter (`port/src/mesh_stats.rs`,
  `port/src/quota_enforcer.rs`, `port/src/exportfs.rs`):** Explicit LE codecs
  for 64-byte `R9CS0001`, 104-byte `R9MS` (explicit full-width owner kind and
  UID, typed flags, and a checked `u32` narrowing of the authoritative `u64`
  policy sequence that errors on overflow), and 152-byte `R9CF0001` carrying
  the full `u64` policy generation; record-aligned strict pagination. The pure
  quota core uses fixed-capacity cache-line slots with safe idle reclaim,
  verified full-width owner identity, one aggregate anonymous parent with 32
  fairness buckets, stable debt across profile changes, byte/IOPS/FID rollback,
  short-read refunds, and throttle-window snapshots; export admission paces
  bounded deferred requests before dispatch. `Tcompound` inner opens inherit
  outer `EXT_OBINARY`, and `Rcompound` carries volatile `EXT_QID_VOLATILITY`
  across a trailing `Tclunk`; `r9-9p` server compound opens receive the same
  outer format marker. The `/net/mesh` namespace and export admission are
  wired; canonical guest and venue evidence remains pending.
- **Meshviz and collector (`sys/src/libstd_r9/examples/meshviz/`,
  `r9-gpui`):** Fixture-driven deterministic layout, bounded quadratic
  flattening and monochrome capsule coverage atlas (1 MiB budget, 256 tiles,
  4096 segments, current-frame pinning), complete ordered scene model with
  empty-graph chrome, degraded-over-shaping precedence, inspector provenance,
  idle skip/single presentation, strict R9MS/R9CF decoders, and a bounded
  single-flight budgeted collector with generation checks and active
  cancellation accounting. `R9Window::shared_atlas` gives one narrow
  accessor to the active presenter's atlas. Interactive presentation and
  canonical desktop-QEMU window evidence remain pending.
- **Scoped inference (`r9-infer/src/guardrail.rs`):** Authenticated
  MAC-verified principal capabilities from a sealed transport bridge enforce
  full-u64 policy generations, principal-owned sessions, bounded total/
  per-principal sessions, prompt/output/token limits, model-control
  `DELEGATE` permission (anonymous/system pool get no implicit permission),
  and `RemoteLlm`/`ExportedGpu` scope admission without touching GPUI or
  display state. Host tests cover the capability bridge and guardrails; no
  hardware inference claim is made.
- **Evidence and safety:** Host tests cover the modules above and are recorded
  in `docs/mesh-telemetry/VERIFICATION.md` §9. No new unsafe blocks, syscalls,
  9P envelope changes, model downloads, or physical claims were introduced.
  Mali stays fail-closed, RK3588S has no V3D path, Raspberry Pi/V3D remains
  scope-pending, and no physical or canonical QEMU completion is claimed.

## Live sealed mesh path (2026-12-27)

`port/src/mesh.rs` parses the extended Factotum `done` tail into verified
capability identities, installs signed canonical `R9RBAC\0\0` policies through
`#m/ctl rbac`/`rbac-hex` with a monotonic full-`u64` sequence floor, and keeps
a heap-backed `PrincipalMeterTable` shared per exporter process. `ExportSession`
keeps its transport on the heap so the 44 KiB kernel stack survives the live
mesh path; volatile stats replies report class `0x80` with zero lease mode and
no page/bulk conversion. `port/src/forward.rs` deducts residence time from a
forwarded relative `EXT_DEADLINE` and drops expired requests before upstream
exchange. `r9-rbac` keeps canonical quota profiles across role joins.

Earlier pre-cutover aarch64 HVF two-guest telemetry runs
(`nix/gates/mesh-telemetry-a64.sh`, captures under `target/gates/`) booted two
guests on a QEMU stream link with the then-current narrower RBAC/owner
encodings: guest A loaded signed policy seq 1 and exported, guest B proved
owner and auditor `meshviz --probe-once` R9MS reads, denied the guardrail
persona, then held one sealed session open while A loaded policy seq 2 with a
quota revision and probed again (`policy_seq=2`); a recorded 1000-probe
`meshviz --probe-soak` after reload completed 1000/1000 OK with
`465 bytes/probe`, `945/919 probes/s`, and zero close bytes, and host stress
measured per-probe network overhead
(`bytes_p50/p95/p99=1384`, worst reservation `7988`). Those runs and numbers
are historical and do not establish the canonical `R9RBAC\0\0`/full-width
layout; canonical QEMU gates have not been rerun. The x86_64-linux venue,
canonical QEMU shaping, security-flood, quiescence and desktop-display gates,
optional fleet/minimega runs, and physical evidence remain pending. No new
unsafe sites were added; see `docs/mesh-telemetry/VERIFICATION.md` §10 for the
historical captures and limits.

## Route rebind, forwarding, and sustained-load follow-up (2026-12-27)

`ExportSession::adopt_transport` binds the fresh Noise `done` capability token,
so `port/src/aead_loop.rs` captures `factotum.cap_token()` during the rebind
exchange, refreshes every live fid's reclaim token through
`Mnt::refresh_reclaim_tokens`/`SealedHandles::refresh_tokens`, and only then
replays `Treclaim`; stale or foreign tokens fail closed. `discover` writes the
mount control exactly once per action (it no longer replays a failed one-shot
`rebind` on the alternate alias). An earlier pre-cutover aarch64 HVF two-guest
discovery gate (`nix/gates/mesh-discovery-a64.sh`) passed twice end to end:
an authenticated endpoint change drove `Action::Rebind`, the guest preserved
`/n/remote` and `/srv`, revoked the old serial, and reached `ALL-OK`. That run
used retired wire formats and is historical; the canonical discovery gate has
not been rerun.

`port/tests/aead_p6c_forward.rs` proves two-hop relay chains deduct 200+300 ms
of residence (a 1000 ms budget becomes 500 ms at origin) and drop an expired
800 ms budget at the second hop before the origin VFS. `r9-infer --serve --demo`
production CLI tests attach a real RemoteLlm capability, create a session over
9P, reject ExportedGpu scope, and fail closed on missing, tampered, or
wrong-key capabilities. The desktop `meshviz` `--summary`/`--window-once`
checks are wired into the desktop a64 gate; `boot-r9-mesh-telemetry-x64` is
registered for an x86_64-linux venue and has not been run from the recorded
host. All changed Rust remains safe under existing `#![forbid(unsafe_code)]`
boundaries. x86_64 QEMU, optional fleet/minimega, throttled
shaping/security-flood/quiescence, desktop meshviz window execution, and
physical/scope evidence remain separate pending gates; Mali stays fail-closed
and Raspberry Pi/V3D remains scope-pending. Exact historical commits, commands,
captures, measurements, and limits are recorded in the
[telemetry verification ledger](docs/mesh-telemetry/VERIFICATION.md) §11.
