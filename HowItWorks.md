# How r9 Works

**Please update with any material code change!**

This document summarises the flow of each implementation as it currently stands.  We do this because r9 is a hobby project that is dipped in and out of, with months between dips.  In that context, it's really hard to remember how it works and why.  A document like this also serves as a useful introduction to the project.

## aarch64

The crate is a platform tree: `src/platform/{mod.rs,virt/,raspi3b/,raspi4b/}`, dispatched on `--cfg platform="<name>"`, which xtask emits from the `[config] platform` key of the selected `aarch64/lib/config_<name>.toml`.  The raspi modules keep the miniuart/mailbox/GPIO drivers; `platform/virt/` carries the qemu `-M virt` target (PL011 console, GICv2 or GICv3 — dispatched on the DTB's compatible string, generic timer).  gic-version=2 is the TCG reference; gic-version=3 is what qemu 11.1.2's hvf accel requires (`--accel hvf` → xtask swaps in the gicv3 machine/DTB and `-cpu host`).

### Boot contract (qemu virt)

Virt boots the cargo-built **ELF** directly as `-kernel` (no objcopy/gzip flat-image step; `[dist] format = "elf"`), plus `-dtb aarch64/lib/virt-gicv2.dtb`.  On qemu 11.1.2 an ELF `-kernel` boot enters directly at EL1 and passes **x0 = 0** — no DTB pointer — so both DTB consumers substitute the fixed physical address `0x40000000` (where qemu loads the `-dtb` blob): `init_vm` pre-MMU (raw PA, with a putstr marker) and `main9` on the VA side.  Raspi still receives the DTB pointer in x0 from its boot stub.

The DTB is a committed pair: `aarch64/lib/virt-gicv2.dts` (reviewable source, regeneration procedure in its header) and `virt-gicv2.dtb` (the blob) — plus the matching `virt-gicv3.{dts,dtb}` pair for the gic-version=3 machine (hvf; also bootable under TCG, gated by the `virtexec3` profile).  Regenerate on qemu pin bumps: `qemu-system-aarch64 -M virt,gic-version=2 -cpu cortex-a72 -machine dumpdtb=<out>` — the `-cpu cortex-a72` is load-bearing, the default-cpu dump lacks `arm,armv8-timer` and the SMC64 psci IDs — then round-trip through `dtc` (dtb→dts→dtb) and commit both.  Qemu injects `/memory` and `/chosen` at `-dtb` load time, so the committed blob stays minimal.

### Early initialisation (Assembly)

Execution begins in `l.S` at the `start` label.  The entry runs on raspi (stub-loaded) and on qemu virt (ELF entry, directly at EL1) alike.

The code in `l.S` exists to bring us to a state where we can run kernel code in the OS level (EL1).  In order to get there, we run through a number of steps:
1. Disable other cores
2. Ensure we're in EL1
3. Set up an early debug UART for printf-style debugging — cfg-selected per platform: the raspi miniuart body is unchanged; virt writes the PL011 at PA `0x09000000` with zero init (qemu pre-configures it).  Once initialisation has completed we output a single '.' so we at least know we've gotten that far.
4. Set up a set of initial page tables and enable the MMU.  Tables are configured to identity map and to map in kernel space, with a recursive page table entry.  The identity map ensures the code in l.S can continue to run once the MMU is enabled, and allows it to then jump into the higher half of the address space.  The identity window is per-platform: raspi maps PA 0–2MiB (kernel at `0x80000`); virt adds a second 1GiB block at PA `0x40000000` covering the kernel (`0x40080000`) and the DTB.  Note that qemu's ELF entry skips the EL2 path below, so enables l.S performs there (e.g. `CPACR_EL1.FPEN`) are re-done Rust-side on virt (`init_vm`).
5. Set up the initial stack (size set by STACKSZ - 4KiB), defined to be in BSS at the bottom of the file.
6. Clear the BSS.
7. Jump into the rust code, entrypoint `main.rs::main9`.

### Initialisation (Rust)

We're now in rust, in `main9`, and at a highlevel we:
1. Set up interrupt handlers early (`trap::init` installs the EL1 vector table) so that we get a bit of feedback if things go wrong.  IRQ unmask is deliberately split out (`trap::unmask_irq`) — see the ordering rule below.
2. Parse the device tree, enabling more informed initialisation.
3. Set up the mailbox (rpi-specific, but allows us to extract more information from the hardware, and interact directly in certain ways).
4. Initialise the [console](#devcons), ensuring we can use `port::println` to write to the UART.  On virt this is a `Pl011Uart` discovered from the DTB (`arm,pl011` → translated reg block → MMIO map), polled-TX, no GPIO/mailbox setup.
5. Write out some useful system information.  On virt the "what machine am I on" slot is DTB-derived (memory range from `/memory`, `found:` lines for `arm,pl011` / `arm,cortex-a15-gic` / `arm,armv8-timer`) instead of the mailbox board dump.  Right after the banner, an initrd configured via TOML data gets its probe marker (`initrd: start=… end=… size=…`, parsed from `/chosen` `linux,initrd-start/end`, validated against the `/memory` node, reserved in pagealloc) and a paqfs proof: the image range is mapped into the kernel table at KZERO+PA (the same `VaMapping::Offset(KZERO)` convention vminit uses for the DTB) and `port::paqfs` walks the image root, printing one `paqfs: <name>` line per root entry.  With no initrd configured the line is `initrd: none` and the paqfs path never runs.  qemu's `-initrd` is never used: on qemu 11.1.2 it does not deliver for ELF kernels, so xtask places the image with the generic loader and patches `/chosen` into a target/ DTB copy (fdtput, two BE cells per u64).
6. Set up [virtual memory](#virtual-memory) in rust.  (After switching we no longer need the pagetables set up in early initialisation.)
7. Write out the page tables.
8. On virt without `dev_exec`: arm interrupts, then idle in `wfi`.  Under `dev_exec` (04-05): arm interrupts, then run the first-process exec orchestration (below) — it never returns.  On raspi: loop.

### Interrupts (virt)

Device drivers are DTB-discovered, never hardcoded address tables:

- **GIC** (`platform/virt/gic/`): `mod.rs` dispatches on the DTB — `arm,gic-v3` → `gicv3.rs`, else `gicv2.rs` (`arm,cortex-a15-gic` falling back to `arm,gic-400`) — behind one contract (`init`/`enable`/`ack`/`eoi`, spurious INTID 1023 acked but never EOI'd).  **v2**: GICD/GICC reg blocks mapped via `map_device_register`; `enable(intid, prio)` does the ISENABLER/IPRIORITYR read-modify-write and writes ITARGETSR (cpu0) for SPIs only; `ack()`/`eoi()` are GICC_IAR/GICC_EOIR.  **v3** (the hvf shape): the CPU interface is system registers (ICC_IAR1_EL1/ICC_EOIR1_EL1 ack/eoi, ICC_PMR_EL1 accept-all, ICC_IGRPEN1_EL1 enable) and SGIs/PPIs live in the per-CPU redistributor — found by matching GICR_TYPER affinities against MPIDR_EL1, woken first (qemu resets GICR_WAKER asleep; a sleeping redistributor silently drops every PPI — dead timer, dead console), all lines set Group-1 (GICD_IGROUPRn + GICR_IGROUPR0), distributor enabled ARE_NS|EnableGrp1NS (RWP-polled), SPIs routed to the boot CPU via GICD_IROUTERn.
- **Generic timer** (`platform/virt/timer.rs`): CNTP, PPI 14 → INTID 30.  `CNTFRQ_EL0` is read at runtime on every arm (62.5MHz under TCG, 24MHz under HVF — never hardcoded); the tick handler re-arms TVAL and (04-07) runs the D-13 preemption entry `proc::preempt()` on every tick.  The slice is 1000 Hz (1 ms): the whole userland era runs only a few ms of wall time under TCG, so a slower slice never expires mid-userland (kernel trap/syscall context is IRQ-masked — an expiry while masked is taken at the next eret-to-EL0).  The tick print is `cfg(not(dev_exec))`-gated (04-05, Pitfall 3) and divided down to 1 line/sec so the Phase-3 virt profile's pacing is unchanged.
- **PL011 RX** (`platform/virt/pl011.rs`): INTID 33 (an SPI, so it gets the ITARGETSR write).  `init_rx` arms IMSC=RXIM|RTIM and CR=UARTEN|TXE|RXE; the handler drains the FIFO on FR RXFE and echoes bytes verbatim via raw DR writes — lock-free, because an IRQ-context lock can deadlock against its interrupted holder.

**Ordering rule:** `trap::unmask_irq()` is called LAST, after the GIC, timer and UART RX paths are armed — an IRQ taken before its handler exists falls into the generic trap path (dump + halt).  The idle loop is `wfi`; trap.S's `eret` resumes it after each IRQ.

`trap()` dispatches IRQs from both EL1 and EL0 origins (ack → timer tick (which under dev_exec drives the 04-07 preempt/reschedule) / UART echo → exactly one EOI → return — an EL0-origin IRQ erets back into userland — possibly a DIFFERENT process — through the same shared restore tail) and dumps the full `TrapFrame` (x0–x30, sp/pc/psr/type) for anything else from EL1 — with esr/far printed from live `trap()` locals, not the frame — then prints `kernel halted` and parks in `wfi` — a deterministic stop rather than a silent wedge.  Lower-EL instruction/data aborts route to the demand-fault handler, EC 0x15 (SVC) routes to the real syscall dispatch (04-06; 04-07's RFORK/AWAIT included), and other EL0-origin sync exceptions kill the process loudly.

### Trap frame = Harvey's Ureg (Phase 4, D-05/D-08)

The `handle_interrupt` frame IS Harvey's `Ureg` (`harvey:arm64/include/ureg.h`) field-for-field — 35 × u64: x0–x28, x29, x30, then `sp`, `pc`, `psr`, `type`; sizeof 280, align(16), so the frame stride stays 288 with the Ureg at the frame base.  One unified frame serves all 16 vectors.  The frame goes on the CURRENT kernel stack — there is no stack switch (04-05; the 9front arm64 shape): EL1h-origin traps build it on the interrupted kernel stack, EL0-origin traps on `SP_EL1` (which `trap_return` leaves at the trapping process's kernel-stack top).  An earlier switch-to-`interruptstackbase` entry clobbered x0 with the stack address before the first store — every frame's x0 held the interrupt-stack top, silently poisoning the SVC number and any EL0-context x0 — and never restored the interrupted EL1 sp on return; the 04-05 runtime gate exposed both.  `sp`@248 is sourced per trap origin: EL0-origin vectors read `SP_EL0`; EL1-origin vectors store the entry sp (`sp`+288 after the frame alloc — on EL1h, `SP_EL0` holds a stale user SP, not a kernel-context value).  `pc`@256 is `ELR_EL1`, `psr`@264 is `SPSR_EL1`, `type`@272 carries the vector index 0–15 (kernel-side informational).  `ESR_EL1`/`FAR_EL1` are no longer frame fields — `trap()` reads them live at entry and passes them as dispatcher arguments, so a stale-frame syndrome read cannot corrupt fault decode.  The restore tail is factored out of line as the exported `trap_return` label (04-05): the macro branches to it after `trap_unsafe`, and exec's first EL0 entry rides it via the `trap_return_exec` wrapper (x0 = the seeded frame → sp, branch in) — the ONLY way EL0 is ever entered; `swtch` never enters EL0.  The restore writes `ELR_EL1`/`SPSR_EL1` from the frame always, and `SP_EL0` only when `frame.psr & 0xF == 0` (returning to EL0t) — an IRQ that interrupted EL1 kernel code never scribbles a kernel address into the user stack pointer, and an EL1h return's `add sp, #288` reproduces the interrupted kernel sp exactly.

The layout is a published cross-repo contract, gated at build time in two layers (D-06): in-crate const asserts in `trap.rs` fail `cargo build` on any drift (always on, no Harvey checkout needed), and `cargo xtask ureg-check` parses the `ureg.h` of the per-architecture Harvey tree resolved by `xtask/src/harvey.rs` (no built-in default; D-01/D-21, see "The Harvey tree supply and the resolver contract" below) and fails every boot-test profile on field/order/count drift.  The canonical statement is the "Kernel-side enforcement (Phase 4 appendix)" section of `harvey:arm64/ABI.md`, which also carries the pinned offset table and the kernel-side argument-read rule (`args at ureg->sp + 8`; `SP+0` reserved).

### Userspace-exec machinery (Phase 4, R9-02/R9-03)

The proc/exec/fault spine is compiled into every build config; 04-05 wired the runtime path (`--config virtexec` = `dev = ["exec"]`): after IRQ arming + unmask, `exec_bootstrap` mounts the initrd paqfs as **devroot** (`port/src/devroot.rs` — attach/walk/open/read/stat over the stateless reader, D-15), sources `/init` through it (walk → open OEXEC — one mechanism), builds the first proc, and `exec_into`s it.  Then the D-10 teardown: the proc's fully-built root table replaces the TTBR0 identity map (`vm::switch(_, RootPageTableType::User)` — closes Phase-3 WR-01; the identity map now exists only for the pre-MMU→MMU transition), the immediate `exec: ttbr0 switched, console alive` print proves all runtime MMIO is TTBR1-side, and `trap::trap_return(frame)` erets into EL0 from the seeded forkret frame.  Serial evidence on the virtexec profile: banner → `initrd: start=…` → `paqfs:` root entries → `ctr_el0: 0x…` (the probed cache geometry) → `devroot: /init open` → `exec: entering EL0 pc=… sp=…` → ttbr0 proof → demand-fault markers → the staged init's syscalls (04-06's real dispatch — see below).  The D-12 experiments (the raspi-gated user-table singleton init and the syscall-exit experiment) are deleted — git history preserves them.

- **Process scaffolding** (`aarch64/src/proc.rs`): `Proc` carries its own 16 KiB kernel stack, its own root page table (one pagealloc'd page per process with the recursive slot-511 self-entry — the pre-04-05 `USER_PAGETABLE` singleton was deleted in 261103-p64, having been dead since the per-process era), a 16-slot fd table, a mapping log (per-mapping va/phys/size/kind for rfork-copy/exit-free), the stashed trap frame pointer, and note/wait/errstr slots.  `PROC_TABLE` is a fixed 8-proc array behind the MCS-lock idiom, taken only briefly in process/boot context — never across the fault handler.  Trap-context code reaches the current proc via `proc::current()`'s `ProcGuard` (261103-p64: the raw-pointer deref lives only in the guard's Deref/DerefMut behind the single-CPU/IRQ-masked invariant; the pointer itself is an `AtomicPtr`, written in process/boot context only).
- **a.out loader** (`aarch64/src/exec.rs`; since plan 09-18 a static ELF64's reader beside it, `port/src/elf.rs` — the image table's subsection under the userland): parses the big-endian Plan 9 header (R_MAGIC arm64 `0x8C47`, 40-byte HDR_MAGIC form, real entry the BE u64 at bytes 32..39) and validates the donor sysexec check set — entry inside text, text+data+bss below USTOP — before any mapping exists.  Exec maps EXACTLY two eager pages (demand-fault-everything, D-09): the top-of-stack seed page and a zeroed Tos page below it, written via their KZERO+PA kernel aliases (the proc's table is not active yet), with `[argc][argv0]…[nil]` + strings laid out per 9front's execregs.  A zeroed TrapFrame at `kstack_top - 288` (R0=tos, SP→user stack, PC=entry, PSR=0 EL0t, LR=0) is the forkret shape: the normal trap-restore path `eret`s into EL0 from it, and the first instruction fetch faults.  r9 owns the user address-space policy (D-11): USTACKTOP = `0x0000_8000_0000_0000`, 16 MiB stack bound, USTOP below it; text/data VAs come from the 7l-fixed header (text maps from 0x10000 with the header included, data at the 64K-aligned VA above text).
- **Demand-fault handler** (`aarch64/src/fault.rs`): trap()'s EC split routes lower-EL instruction/data aborts (EC 0x20/0x24) to `user_fault(frame, esr, far)` — ESR/FAR read live at trap entry, never frame fields.  The faultarm64 class table routes translation/access-flag/permission/TLB-conflict to the demand path; text/data pages are read from the proc's paqfs byte source at byte granularity (text file offset = pageVA − 0x10000; data = (pageVA − data_va) + 40 + textsize) and written THROUGH the user VA (the faulting process's TTBR0 is live — no aliasing, no PAN on cortex-a72), followed by the CTR_EL0-derived `DC CVAU` → `DSB ISH` → `IC IVAU` → `DSB ISH` → `ISB` sequence on the user VA after every text page-in (geometry always discovered, never hardcoded).  bss/stack/tos faults map zero pages; stack growth is bounded at 16 MiB; a fault on an already-mapped page or outside all segments kills the process loudly (print + Moribund + park), and a kernel-context FAR panics loudly (T-04-09).  Evidence markers (`fault: text page-in va=…`, `fault: data page-in va=…`, `fault: stack growth va=…`) prove demand paging on serial.  Page-ins CLAMP the file read to the segment's exact content end (04-06): the paqfs entry's length spans the whole file (syms included), and an unclamped read bled file bytes into the bss window of the last data page — exits()'s `onex[i].f` read `tas.s` as a function pointer before the clamp.  EC-0x15 SVCs route to the real dispatch (below); other EL0-origin sync exceptions take the faultnote-shaped kill path; the EL1-origin panic dump is unchanged.
- **Syndrome decode** (`aarch64/src/registers.rs`): `EsrEl1IssDataAbort` (WnR = bit 6, write-not-read) + `DataFaultStatusCode` mirror the instruction-abort idiom, with lower-EL constructors; host unit tests pin both decoders.

### Syscall dispatch + EXEC (Phase 4 plan 04-06, SC#2)

The EC-0x15 SVC path is real now: `trap()` routes to `syscall::dispatch(frame)` and returns — the shared `trap_return` tail's `ldp x0` pop propagates `frame.x0` to user R0, so the result writeback mechanism is the one that has existed since Phase 3.  The wire ABI is the frozen contract (Harvey `aarch64/ABI.md`): number in R0 (`frame.x0`), args read from user memory at `frame.sp + 8` in 8-byte slots (`SP+0` is the reserved LR slot the stub's `MOV R0, 0(FP)` materializes), result in R0.

- **The measured table** (`aarch64/src/syscall.rs`): `static DISPATCH: [Option<fn>; 55]` over Harvey's frozen `sys.h` numbers 0–54.  The implemented set is exactly the 04-01 donor trace ({pwrite(51), open(14), pread(50), close(4), exits(8)}) plus the D-14 named core's EXEC(7) — zero guessed syscalls (the trace carries no brk_(24)/segbrk(12), so they stay None).  A None entry prints `syscall N unimplemented` and returns -1 — loud, never wedged (D-14).
- **The user-pointer boundary (T-04-11 → T-p64-01, 261103-p64):** every user-VA argument — the Sargs block itself, buffers, path strings, the argv array and each pointed-to string — goes through the **`usermem` module** (`aarch64/src/usermem.rs`): `UserSlice`/`UserSliceMut`/`UserPtr`/`UserString` constructors FUSE `Proc::validate_user_range` (segment membership) with `fault::ensure_user_resident` (the 05-06 cold-buffer zero-page-in), so no call site can ever forget residency again; the raw slice/pointer materializations live ONLY inside usermem behind per-site SAFETY comments (the calling proc's TTBR0 is live in its syscall context).  **Model rule (locked):** this is the Plan 9 per-process route — each proc runs on its own root table with the kernel mapped, so a syscall accesses the caller's user VAs directly in-process; r9 has NO Linux-style separate-paging user/kernel split and no copy_from_user-class bounce layer, and none may be introduced (UserString's bounded NUL scan into an owned Vec is terminator semantics, not a paging model).  Two documented `validated_only` constructor variants preserve the pre-usermem validate-without-residency shape exactly where it existed (the Sargs block — resident by construction, the stub wrote through it — and NOTED's saved-ureg window — forced resident at delivery); UNSAFE-AUDIT.md flags the class.  Strings are copied out byte-wise with a bound (ERRMAX); EXEC's argv is bounded at 32 args × 128 bytes.
- **Devices (D-15):** fd 0/1/2 are devcons chans preopened at proc construction.  devcons writes go byte-verbatim through the Console MCS lock + PL011 polled TX (`port::devcons::write_bytes` — no `\n`-cooking on the device path, so user-visible markers originate from the EL0 binary's own pwrite); reads drain a lock-free PL011 RX ring filled by the INTID-33 handler under `cfg(dev_exec)` (the Phase-3 echo stays under `cfg(not(dev_exec))`), returning 0 on empty — no blocking console-read this phase.  The timer tick's line is `cfg(not(dev_exec))`-gated (Pitfall 3), and since 2026-12-06 it is an `iprint!` ([console](#console)): no IRQ-context code ever takes the print lock once syscalls can print.  devroot chans read via the paqfs reader's `read_at`; OPEN resolves devroot names (component-wise walk from the root) plus the literal `cons`/`#c/cons`; pread/pwrite offset -1 is the streaming channel offset (Pitfall 7 — Harvey libc `write()` IS `pwrite(fd, buf, n, -1)`).
- **EXEC** (`exec::exec_replace`, Plan 9 sysexec semantics): PARSE the new image's header (an a.out's, or since plan 09-18 a static ELF64's program headers) + the seed-fit precheck FIRST (any failure → -1/errstr with the old image intact), FREE the old user mappings second (each leaf entry cleared before its phys page returns to the allocator — a stale translation can never point at a recycled page), SEED third (fresh seed-stack + Tos pages, new segment records and byte source), then REWRITE THE LIVE TRAP FRAME in place (`seed_el0_entry`: R0 = tos, SP → new stack, PC = new entry, PSR = 0, LR = 0).  The dispatch return erets into the new image; success never returns to the old one.  The proc keeps its pid, kernel stack, root table, and fd table (fds survive exec).  The handler returns the new tos_va so dispatch's `frame.x0 = result` writeback agrees with the seeded x0 by construction.
- **EXITS** copies the optional message first, frees the proc's user pages + root-table page + kstack pages (the mapping log + the construction-recorded `kstack_pas`), marks Moribund, prints `process N exited: "msg"`; when no non-Moribund proc remains it prints `all user processes exited` and parks in the clean wfi halt (04-07 turns this into a reschedule).  The kstack/root-table free runs last — the handler executes on that kstack until the park, safe because nothing allocates afterwards in the single-process era.
- **SC#2 execution gate:** `cargo xtask boot-test --arch aarch64 --config virtexec` asserts the ordered chain banner → `exec: entering EL0 pc=0x…` → `init: r9 EL0 alive` → `hello aarch64 harvey` (the committed Phase-2 bisect binary, sha256-pinned in the staging supply chain, printed via the real EL0 svc path) → `all user processes exited`, with an always-on negative scan (`panic`/`Unhandled interrupt` fails any non-panic profile).  The consolidated evidence log lives in Harvey at `.planning/phases/04-r9-userspace-exec-harvey-r9-abi/04-06-sc2-boot.log`.

### Preemptive multi-process (Phase 4 plan 04-07, SC#4 rfork/fd-ops + D-13)

The single-process exec path is now a small preemptive multi-process system: per-process kernel stacks, tick-driven round-robin, RFORK with an eagerly copied address space, and AWAIT/EXITS wait records.

- **Per-process trap stacks (T-04-14, Pitfall 10):** trap.S's entry RECORDS the frame it builds into the `CURFRAME` data symbol, and the `trap_return` tail RELOADS the frame base from `CURFRAME` as its first instruction — a tick may preempt mid-trap, so the tail pops the NEW current proc's frame.  The final stack-pointer step is uniform `frame + 288` for BOTH origins (05-01): every frame the tail restores sits at entry-stack-top − 288 by construction (EL0 entries via the SP_EL1 == current-kstack-top invariant, EL1h entries via the entry's own `sub`, fork/exec seeds via placement), so frame + 288 IS the interrupted kernel stack top — the post-swap CURKSTACK value included.  The pre-05-01 tail instead loaded CURKSTACK through x9 AFTER x9's frame slot had been restored — every EL0t-bound eret resumed userland with x9 = the kernel-stack top, and a tick landing with x9 live destroyed it (the note-timeout/wild-write flake; see the 05-01 section below).  Both symbols are Rust statics in proc.rs written only under the PROC_TABLE lock or in IRQ-masked trap context (single CPU); CURKSTACK remains as proc.rs's record of the invariant — nothing reads it now.
- **Tick round-robin (D-13):** `proc::preempt()` from the timer tick acts only when the current proc is Running (i.e. the IRQ interrupted EL0); `reschedule()` then stashes the live frame (CURFRAME) into the current proc, marks it Ready, and installs the next Ready proc — current pointer + CURKSTACK + CURFRAME + TTBR0 as one PROC_TABLE-locked step — printing one `sched: switch old->new` marker per switch (marker-not-order evidence).  The trap tail's CURFRAME reload returns to the NEW process: IRQ-from-EL0 + return-to-a-different-process is exercised, not deferred to Phase 5.
- **swtch (rewritten):** the pre-existing aarch64 swtch.S was never called and could not round-trip (it pushed x19..x30 in the same order it popped them — on a descending stack every register resumed from a different slot — and sourced SPSR/ELR from stack garbage via a trailing eret).  It is now a symmetric struct save/restore against `swtch::Context` ending in `ret`, used ONLY for kernel-context (blocked mid-syscall) switches; EL0 entry/exit never rides swtch.
- **Blocking syscalls (the machinery 04-08's notes and Phase 5's real init stand on):** AWAIT marks the proc Blocked and `proc::sched()` swtch'es into the scheduler context (`sched_loop` on the legacy interrupt stack, seeded on first use).  The sched loop's `pick_next` applies the same locked CURKSTACK + CURFRAME + TTBR0 + current swap BEFORE resuming a proc, then resumes a blocked-mid-syscall proc via swtch (its saved `Proc.context`) or any other Ready proc via `trap::trap_return(frame)` — the only EL0 entry.  Nothing Ready → wfi with IRQs briefly unmasked; the post-wfi re-scan dispatches.
- **RFORK(19)** (`proc::rfork_clone`): donor sysrfork flag validation (rejects (RFFDG|RFCFDG), (RFNAMEG|RFCNAMEG), (RFENVG|RFCENVG) together, and RFMEM|RFNOWAIT without RFPROC); RFPROC required, supported bits ⊆ {RFPROC, RFMEM, RFFDG, RFNOWAIT, RFREND, and r9's own RFSTACK since plan 09-16}, everything else a loud -1 errstr.  The child gets a fresh proc (new kstack + root table), the parent's user mappings — each a fresh eager copy (no COW: T-04-15) except that under `RFMEM` the data and bss pages are shared (plan 09-05), a `shared`-class segment is shared by every fork (plan 09-05b) and under `RFSTACK` so are the stack pages (below) — a dup'd fd table (fresh Chan values — `Chan::dup`), mirrored segment records + paqfs byte source, and a copy of the parent's live frame on its own kstack with the first argument register 0 (donor forkchild; under `RFSTACK` its stack pointer is the call's second argument instead).  Parent's wire result is the child pid.
- **AWAIT(47)/EXITS wait records:** EXITS (unless the child was rfork'd RFNOWAIT) posts a wait record into the parent's PROC_TABLE slot queue and wakes a Blocked parent (Blocked → Ready); AWAIT consumes records in post order and formats the Plan-9-shaped `{pid} 0 0 0 "{msg}"` message into the validated user buffer, blocking via `sched()` when a child is still live and erroring `no children` otherwise.  EXITS of the last active proc keeps the 04-06 all-exited marker + clean wfi halt; otherwise it frees (kstack LAST — the swtch save writes only the table-resident context, never the freed stack) and hands off to the sched loop.
- **Arg-width discipline (donor-faithful):** 7c materialises int/uint-width arguments with a 32-bit store into the 8-byte slot, leaving the upper half as stack garbage — the donor's `va_arg` reads only the slot's low half for a 4-byte type (9front arm64/include/u.h: `sizeof(mode)==4` selects `((mode*)list)[-2]`), so handlers mask int-width args to 32 bits (await's buflen, errstr's n, rfork's flag, the fd args, open's mode).  Caught by the first virtmulti run: await's buflen arrived as `0x7fff0000007f`.  ERRSTR(41) joined the dispatch table for libc's `%r` (rerrstr calls it twice) — a measured caller, not a guessed one.  **`long` is 32-bit in Plan 9 C on every arch (7c `SZ_LONG=4`; only `vlong` is 64-bit), so pread/pwrite's `long n` is masked too (05-01)** — the D-15 stacksmoke's deep recursion left pointer garbage in the reused stack pages and the unmasked n read as a ~128 TiB write, failing validation and silently dropping print() output; shallow stacks never saw it (fresh demand-paged pages are zeroed).
- **virtmulti profile:** `aarch64/lib/config_virtmulti.toml` is byte-identical KERNEL config to virtexec (same `dev = ["exec"]` cfg, same initrd); only the xtask assertion set differs, selected by config NAME (documented beside the BootTestStep selection idiom).  The staged init rforks child A (exec /hello) + child B (exec /smokefork) and awaits both; smokefork verifies /hello's R_MAGIC header via open/pread/close (fd-ops smoke) then rforks + awaits its own child.  Assertions: banner → exec entry → init print (ordered), then the five smoke markers EACH AT LEAST ONCE + ≥ 1 `sched: switch` line (unordered, D-13), then all-exited — plus the always-on negative scan.

### Notes + devproc-lite (Phase 4 plan 04-08, SC#4's notes half)

The last syscall family the shell-era binaries need: Plan 9 notes (async messages between processes).  There is NO postnote syscall — libc `postnote(PNPROC, pid, msg)` opens and writes `/proc/<pid>/note`, so the note arrives by a device write.

- **devproc-lite** (`port/src/devproc.rs`): the D-16 hard scope — it serves per-process note files and nothing else.  Walk accepts a numeric pid component under the root, then the literal name `note`; every other name is a walk error.  Open is write-only on a note chan; write decodes the target pid from the chan's qid, bounds the message to ERRMAX (NUL-terminated copy), and hands it to the arch-side post hook (`proc::post_note` — registered at boot via `set_post_hook`, the same dependency inversion as devcons's `Console::set_uart`, because the proc table lives in the arch crate).  The write resolves ONLY the addressed pid (T-04-17 — no broadcast, no group semantics).  libc postnote runs unmodified.
- **NOTIFY(28)/NOTED(29)** (the dispatch table's notes pair): NOTIFY validates the handler VA is 4-aligned and inside the proc's OWN text segment (T-04-17 — a process can never install a handler pointing outside its image), then stores it on the proc (nil clears; rfork inherits it, exec clears it + the queued notes — donor newproc/sysexec semantics).  NOTED takes the action: NCONT(0)/NRSTR(3) copy the saved Ureg — the frozen 280 bytes, NOT r9's 288 frame stride (Pitfall 6's field-offsets-only crossing rule) — over the live frame in place after validating the resume pc/sp (the source pointer is kernel-tracked, the donor's `up->noteureg`, because libc's `noted(action)` passes no pointer); NDFLT(1) exits with the note message; NSAVE(2) is loud-unimplemented.  NOTED's success takes the dispatcher's special return path: dispatch returns WITHOUT the `frame.x0` writeback, because the handler already rewrote the frame (the donor `dosyscall` NOTED case).
- **Delivery at the return-to-EL0 boundary** (`trap.rs`'s `deliver_notes`): one check placed on BOTH return paths — after syscall dispatch AND after a handled IRQ — guarded by `frame.psr & 0xF == 0`.  The IRQ path resolves `proc::current_frame()` (CURFRAME) rather than the entry frame, because a tick may have preempted mid-trap: the proc about to return to EL0 is the CURRENT one, and CURFRAME is the frame the tail actually restores.  The construction is the donor `notify()` verbatim: push a 256-byte debug preserve + the 280-byte Ureg copy + the note string (ERRMAX slot) + the arg homes `[sp+8]=nureg, [sp+16]=&msg` onto the USER stack, then `frame.x0=nureg, frame.pc=handler, frame.link_register=0` — libc's `void f(void *ureg, char *msg)` handler signature is satisfied exactly (the smoke's `noted(NCONT)` path — `notejmp.c` — edits the saved ureg's r0/pc/sp and resumes).  T-04-16 (the donor okaddr port): the whole write window is validated user-writable via `validate_user_range` BEFORE any write and forced resident (`fault::ensure_stack_resident` — an in-segment-but-unmapped page would EL1h-abort mid-delivery); an unwritable/misaligned target or a missing handler kills the process loudly with the note printed (the exits path), never a partial write, never a kernel write to a bad user VA.
- **SC#4 gate:** the staged init rforks child C (exec /smokenote), spins (ordering the postnote after the child's exec+notify — no rendezvous this era — and providing the preemption window), posts `smoke` via unmodified libc postnote, and awaits all three children.  The `--config virtnotes` profile (same kernel config as virtexec/virtmulti, name-selected assertions) requires the smokenote pair `smokenote: got note` + `smokenote: resumed` on top of the multi marker set; the always-on negative scan additionally fails on `note-timeout` (a delivery that never happened) and any `syscall N unimplemented` line (D-14: a measured-set gap is traced and implemented, never silenced).  Evidence: Harvey `.planning/phases/04-r9-userspace-exec-harvey-r9-abi/04-08-sc4-boot.log`.

The canonical frame/ABI contract remains the "Kernel-side enforcement (Phase 4 appendix)" section of `harvey:arm64/ABI.md` (D-07) — the delivery's pushed Ureg copy is exactly the frozen `sizeof(Ureg)=280` documented there.

### Note-race fix, stack-growth smoke + harness hygiene (Phase 5 plan 05-01, D-14/D-15/D-16)

Three Wave-0 items the shell path leans on:

- **The note-timeout race, root-caused and fixed (D-14).**  The pre-existing flake (~1/3 virtmulti/virtnotes runs) was ONE mechanism with two symptoms, both captured pre-fix (Harvey `.planning/phases/05-shell-boot-one-command-integration/05-01-evidence/`): smokefork killed storing through x9 = its own kernel-stack top (the wild-write logs), and smokenote's handler printing `got note` while main still exited `note-timeout` (the resumed loop counter was destroyed).  The shared `trap_return` tail restored x9 from the frame and then re-used x9 as scratch — the psr re-read and the EL0t CURKSTACK load — before `eret`, so every EL0t-bound trap return resumed userland with x9 destroyed; a tick landing with x9 live (7c uses it as an ordinary caller-saved temporary in straight-line code) corrupted the pointer or loop counter there.  The fix removes the per-origin final-sp branch entirely: every restored frame sits at entry-stack-top − 288 by construction, so a single `add sp, #288` reproduces both origins' final sp with no post-pops scratch.  Frozen TrapFrame layout untouched (ureg-check 35/35); WR-04 psr sanitization and the WR-05 in-handler guard stay.  20/20 virtnotes + 20/20 virtmulti consecutive clean (at the pre-fix rate, 20 clean pairs hide the bug with probability < 0.03 %); full profile fan green.
- **Stack growth is execution-evidenced (D-15's staged half).**  Harvey's `build/aarch64/stacksmoke.c` (7c, staged via stage-build.sh like its siblings) recurses depth 64 with a 256-byte live frame per level — ~16 KiB beyond the two eager seed pages, forcing multiple `fault: stack growth` page-ins — then prints `stacksmoke: depth 64 ok, checksum …` through the real EL0 pwrite path.  The staged init rforks it as child D (existing children/markers byte-identical); the virtexec profile's marker set gains the depth marker (presence, never order — D-13).  The bring-up exposed the pread/pwrite `long n` width deviation (see the width bullet above) — the smoke's real value.
- **Boot-test harness hygiene (D-16, phase-04 deferred #2 closed r9-side).**  The harness destroys the profile's serial log BEFORE spawning qemu (a rerun's marker waits can never match a prior run's output — the 04-05 stale-log poison), spawns qemu as its own process-group leader (std `process_group(0)` — zero new deps), and kills the whole group at teardown via `kill(1) -KILL -- -<pgid>` (pass/fail/timeout share the one teardown site).  Verified: a sentinel-seeded log is destroyed by the next run; no qemu survives a completed run; xtask tests 19/19.

### The namespace core (Phase 5 plan 05-04, D-03)

r9 resolves paths now.  The Phase-4 `sys_open` prefix routing (`"cons"`, `"/proc/…"`, else devroot) is RETIRED — resolution lives in `port/src/namec.rs` (314 lines), ported from 9k's `chan.c` namec/walk per the RESEARCH port-don't-redesign mandate, with the mount table in `port/src/pgrp.rs` (200 lines).

- **The device registry is hand-built** (RESEARCH OQ-3 — no generated devtab this era): `'#' + rune → attach fn`, a plain match (`namec.rs:58 registry_attach`) over the established free-function device idiom (dat.rs's `Dev` trait skeleton stays unimplemented — its `Walkqid` is non-constructible).  The parse is rune-aware, so `'#æ'`/`'#κ'` decode to clean unknown-device errors.  The spec bytes are accepted-and-ignored by this era's devices, EXCEPT devenv, which validates empty-only (05-05: a `#ec` attach names the donor's config group and errors loudly — boot's `bind("#ec", …)` is the designed fail-soft path).  devroot is NOT a registry member: absolute paths reach it through the proc's slash chan, the donor's shape.
- **The walk consults the mount table at every directory** (the donor's domount): a mount-point crossing redirects into the mounted chan's tree, and a failed component walk falls through the union in chain order.  The FINAL component redirects only for open/stat-style resolution (`NamecMode::Open`, the donor's Aopen) and bind SOURCES — never for bind TARGETS (`MountTarget`: "subsequent mounts attach to the original directory") or chdir (`ToDir`).  Mount-table redirects fid-CLONE via `devmnt::clone_chan` (the zero-name Twalk idiom, the donor mntwalk's nwname==0 arm) — a bare dup shared the TABLE's server-side fid, and a redirect's open+close Tclunked it out from under every later walk (05-09's ls/ps gate failure; host regression pin `devmnt_mount_redirect_clones_the_table_fid`).
- **pgrp.rs is the per-process namespace**: per-target ordered union chains in 9k's cmount order (MBEFORE latest-first, the underlying directory, then MAFTER bind-order); mount entries carry the frozen MREPL/MAFTER/MBEFORE/MCREATE flag bits plus a mount id, and the underlying directory joins the union as a chain entry (mountid 0) iff the first bind at the point was not MREPL.  `unmount` (the donor's cunmount) and `deep_copy` (pgrpcpy) complete the set.
- **rfork namespace semantics follow fork(2)/9k sysrfork** (the plan text's bullet inverted the flags; the donor governs): RFPROC with NEITHER RFNAMEG nor RFCNAMEG SHARES the `Arc<Lock<Pgrp>>`, RFNAMEG deep-COPIES, RFCNAMEG WIPES (the 05-03 donor-trace finding — init's newns depends on the wipe), and the non-RFPROC branch re-groups the CALLER (boot's own `rfork(RFNAMEG)` before connectroot).
- **The syscall surface grew the measured set** (05-03's real-chain trace — measure-first, loud-unimplemented stays the default): `sys_bind`, `sys_chdir`, `sys_unmount`, `sys_stat`, `sys_fstat`, `sys_brk_` (brk_ ×28 in the trace — boot's dirstat mallocs are gate-load-bearing; brk_ is the bss-break set with the USTOP cap), all T-04-11 validate-then-deref.  `sys_open`/`sys_create` route through namec; the stat(5) wire writer (`dat.rs`'s StatWriter) is shared by every device (convD2M contract: stat returns the byte count).
- **exec maps data+bss EAGERLY** (phase-04 deferred #3 landed): real binaries pass cold syscall-arg pages (7c literals/statics live in never-touched data pages), so exec pre-faults them; text/stack/tos keep D-09's demand model.  T-05-06's no-nested-demand-paging rule holds.
- **`config_virtshell.toml`** (`aarch64/lib/`) is the shell-chain profile: `dev = ["exec", "bootchain"]` — the `dev_bootchain` cfg switches pid 1 from the staged `/init` to the real Harvey boot(8) at `/boot/boot` (`aarch64/src/main.rs:391-397`), and the config carries NO xtask initrd key: the image is baked and delivered Harvey-side (the D-10/D-11 shape emerges here — Harvey's launcher supplies the loader+fdtput argv).

Host tests (`port/tests/namespace_test.rs`, 9/9) pin the registry resolution, the two-component walk, the MBEFORE/MREPL/MAFTER union order, bind-target existence, and the share/copy/wipe rfork matrix against a synthetic paqfs-image fixture — semantics proven before any boot.

Gate evidence (Harvey `.planning/phases/05-shell-boot-one-command-integration/05-04-boot-r9.log`): the Harvey-baked image execs `/boot/boot` as pid 1 through opencons (bind `#c`→/dev MBEFORE + three `/dev/cons` opens through the union), the fail-soft bindenvsrv, the glenda auth no-op, `rfork(RFNAMEG)`, and connectembed's dirstats — `paqfs...` prints, then the LOUD PIPE wall (syscall 21) stops the boot; zero panics, never a hang.

**Since plan 13-01's deferred fixes (2026-12-08).**  Five of the six bear on this section, and each follows the donor as compiled or read whole:

- **A directory something was bound onto lists every member** (`Chan::union_dir`, `port::namec::UnionRead` — the donor's `unionread`, `9/port/sysfile.c`): a directory resolved at a mount point of two or more members carries its union on the chan, one state shared by dup and op_clone; a read of it clones each member in chain order, opens it OREAD, reads at the member's own offset and moves to the next at its end or on any error.  Offset 0 rewinds; no other offset reaches the members.  One reader at a time behind a try-enter cell (a member's read can block in an RPC, which an MCS lock is never held across).  A mount's member is read through a fid of its own, never the mount table's.  `port::namec::dev_read` is the per-device read dispatch, moved here from the two arches' `sys_pread`, and `port::namec::pread` takes the union's branch before it.  `mountfix` is not built.
- **namec reports the failing path and the device's own words** (`port::errstr::{Words, namelenerror}`, the donor's `9/port/chan.c:1250`, pinned against the C as compiled): a refused walk is `'<the path to the failing element> <the error>'` — `'#c/no-such' devcons: name not found`, `'#p/1/bogus' devproc: unknown per-process name` — where every refusal was `namec: does not exist`.  A walk through a non-directory stops at once, before any union is consulted, with the path to the element before it; a union tries every member in chain order and reports the last member's words behind the failing prefix (the donor's `ewalk` and `walk`, `chan.c:948`, `:1026-1051`).  `devmnt`'s walk passes a 9P server's `Rerror` words through, and answers a zero-qid `Rwalk` as `file does not exist`; its other RPCs still say `devmnt: server error`.  An open or a create refused after its walk carries no path (the donor's would).
- **A mount leaves by its service's file** (`devmnt::session_of`, `Pgrp::unmount`): the donor's `cunmount` takes the mounted chan or the conversation it was mounted over; here the conversation is the 9P session, found from a chan's own or from the one fversion parked on a posted pipe end.  `Pgrp::unmount` returns the mount's chans and `sys_unmount` closes them outside the group lock (a mount's Tclunk blocks).  Not changed: the underlying directory's entry is not removable by name, and an MREPL bind's replaced chans are dropped unclosed.
- **The kernel's end of a mounted pipe goes with the mount** (`devpipe.rs`): the pipe's slot holds the 9P session weakly; the session goes when no chan names it, and `Mnt`'s drop closes its two io dups, so the pipe hangs the server's read up as any ended pipe does.
- **errstr(2) is the swap** (`port::errstr::generrstr`, the donor's `9/port/sysproc.c:644`, called by both arches' `sys_errstr`): the kernel's words go out and the buffer's own bytes become the error string, so userland's `werrstr()` sets it; an empty buffer takes the words away, and an n of 0 is `bad arg in system call`.  Until then r9 copied out alone.

### Environment device + kernel-seeded root group (Phase 5 plan 05-05, D-07)

`#e` is real now: devenv (`port/src/devenv.rs`) is a per-process-GROUP key/value store, ported from 9k's `devenv.c` (the phase's port-don't-redesign mandate), registered as rune `'e'` in the 05-04 hand-built device registry (`namec.rs`).

- **The group, not the chan, owns the variables.**  Every `#e` op (walk/open/read/write/create/stat) resolves the OPERATING process's `env_group` — an `Arc<Lock<EnvGroup>>` on the Proc (the pgrp field's exact shape) — through the dependency-injected `current_env_group` hook (the devproc `set_post_hook` idiom; the port crate can't see the arch proc table).  That is the donor's `envgrp(c)` → `up->egrp` dynamic shape: a chan walked by one proc resolves in the group of the proc using it.  rfork semantics follow fork(2)/9k sysproc.c (the plan text's RFENVG/RFCENVG bullet was inverted; the donor governs — the 05-04 RFNAMEG precedent): RFPROC with NEITHER flag SHARES the handle, RFENVG deep-COPIES (envcpy — the copy renumbers qid paths, so newns's `rfork(RFENVG|RFCNAMEG)` per-login `user=`/`home=` overrides never leak back into init's group), RFCENVG starts EMPTY; the non-RFPROC branch re-groups the CALLER the same way.  Host tests pin the whole matrix (`port/tests/devenv_test.rs`), including the dynamic-resolution property.
- **The kernel seeds the ROOT group before the first exec** (exec_bootstrap): `cputype=arm64` (without it boot's execinit builds `//init` and dies), `nobootprompt=embed` (rootserver reads `#e/nobootprompt` FIRST — the method is selected without the `outin()` prompt; a devenv failure hangs there and the boot gate times out loudly), `readparts=0` (skips the sd* partition scan).  The `devenv: seeded …` serial line is the gate's proof, and the 05-04 transitional argv hint is RETIRED — pid 1's argv is back to `[boot]`.  The attach spec must be empty (`#ec` errors loudly; boot's `bind("#ec", …)` is the designed fail-soft path).  create is the donor's strict Eexist-on-dup device op (namec's Acreate existing-file → OTRUNC-open fallback is the sys_create side's business, 05-06); libc setenv's create+write and init's `readenv`/`cpenv` flows are host-pinned.
- **devroot's `/rootfs.img` hardened** (the D-04 two-views counterpart — the kernel walks the paqfs tree for exec; the userspace paqfs server serves the raw image bytes from this node, the exact literal bootr9.c's embed method arg names): mount_initrd now REFUSES an image that ships its own rootfs.img root entry (a named error — one view must never shadow the other silently; the 05-04 provisional let a real entry win silently), and the node's write-side/exec refusals carry named errors.  Reads proxy the image slice with the paqfs reader's own clamp convention (EOF = 0 at/past the end).  Host tests (`port/tests/devroot_rawimg_test.rs`) pin the stat shape (0444, length = image size), the bounds, and the collision refusal.

Gate evidence (Harvey `.planning/phases/05-shell-boot-one-command-integration/05-05-boot-r9.log`): seed line → `exec: entering EL0 … argv=["boot"]` → boot reaches `paqfs...` with no prompt (getenv's two SEEK walls incidentally prove `/env/readparts` resolved through the union-mounted `/env`) → the loud PIPE wall (syscall 21) — zero panics; all staged boot-test profiles green.

### Pipes + fd groups + the connectembed gate (Phase 5 plan 05-06, D-04)

The pipe substrate connectembed rides is real: devpipe (`port/src/devpipe.rs`, registry rune `'|'`), sys_pipe/sys_dup/sys_create/sys_fd2path/sys_seek, and the fd-group rfork semantics — gated by boot's real `connectembed` completing to the loud FVERSION wall with a live paqfs server parked on its pipe read.

- **A pipe is ONE shared object both ends reference** (`Arc<Lock<Pipe>>` on the chan — Pitfall 4's anti-deadlock property: dat.rs's value-copy dup would diverge the ends into per-chan bytes and the 9P exchange would never cross).  The Pipe holds the donor's TWO bounded cross-connected queues (devpipe.c + qio.c): end `i` reads `q[i]` / writes `q[1-i]` — paqfs's stdio mode (`io(1)` reads AND writes fd 1) is only coherent with the direction pair (a single FIFO would let a server consume its own replies).  4 KiB per direction with a named `pipe full` errstr (atomic — never partial, never silent); blocking reads ride the 04-07 block/wake machinery via injected hooks (register-waiter-under-lock + serialized syscalls make the wakeup un-losable by construction); the last write-end close hangs the peer's read queue up (EOF after drain) and `write on closed pipe` errors once the read side is gone; both closed → the donor's qreopen reset.  `Chan` grew the `pipe` Arc slot + `copen` (the donor's COPEN): `Chan::dup` of an open pipe end is a NEW open reference (the open-end count bumps — cclone+incref), and `namec::close_chan` (the donor devclose dispatch) decrements from sys_close, sys_dup's evictions, and the install-failure paths.
- **fd groups are real** (`port/src/fdgrp.rs`'s `FdGroup<N>` behind `Arc<Lock<_>>` on the Proc): rfork's fd semantics per fork(2)/9k sysproc.c — NEITHER flag SHARES the handle, RFFDG deep-COPIES slot-by-slot (pipe chans Arc-share their queue), RFCFDG starts EMPTY.  (The plan's bullet inverted RFFDG vs default — the phase's third flag inversion; the donor governs.  libc `fork()` = `rfork(RFPROC|RFFDG|RFREND)` = COPY, exactly what connectembed's child dup/close choreography needs.)  Since plan 09-13 (2026-12-09) no op on an open fd empties a slot: read, write, `pread`, `pwrite`, `fstat`, `fwstat` and `seek` ride an op-reference (`fd_op_ref`/`fd_op_done`) and the slot keeps its chan — `close`, and `fversion` and `mount`, which transform the fd's chan itself, still take it out — and a blocking pipe op never holds the group lock.  The slot matters because a family's threads share the one table: a sibling's pipe, its two slots found and filled in one visit (`FdGroup::install_pair`), could take a slot an op had emptied (`09-13-SUMMARY.md`).  The slots are heap-backed by a Vec — an inline `[Option<Chan>; 32]` materialized ~5.7 KB on the 16 KiB kstack inside Proc::new and the rfork-chain construction overflowed into the proc's root-table page (the debug trail: SP reads returned UART-register bytes mid-print).  MAX_PROCS 8→16 / MAX_FDS 16→32 (Pitfall 3: init's closefds closes 3..29; pipelines hold several fds), exhaustion paths named.
- **devdup `#d` + devsrv `#s`** (registry runes `'d'`/`'s'`): devdup's open of `#d/N` resolves the CALLING proc's fd N through an injected hook and returns ITS chan (donor dupopen — rcmain's `. -i '#d/0'` rides it); devsrv is the create + fd-number-write registry boot's FATAL-on-failure `srvcreate("boot", fd)` needs — the write binds a REFERENCE CLONE of the caller's fd chan (T-05-11: the Arc keeps the queue alive past the registrant), and open returns the posted chan's clone (05-07's settime path).  sys_create is the donor's Acreate (parent walk, existing-file → OTRUNC-open fallback per OEXCL, device create dispatch — devenv/devsrv are the two creators); sys_fd2path serves the chan's walk-maintained path.
- **The gate's two trace-settled gaps, closed per the plan's carried discipline** (the loud error names the number; never silenced): SEEK(39) (paqfs's libbio Bseek — measured ×72 in the 05-03 trace; the donor sysseek: base 0/1, Eisdir, Enegoff; SEEK_END loud-unsupported — no measured pre-wall caller) and the COLD-SYSCALL-BUFFER class (the gate's first run died at an EL1h DataAbort on paqfs's emalloc'd readBlocks buffer — brk_-grown heap pages' first touch was the kernel's pread write; phase-04 deferred #3's class).  `fault::ensure_user_resident` generalizes 04-08's note-delivery residency (T-04-16): after validate_user_range, the buffer's pages are explicitly paged in (zeroed, classified Bss/Stack) BEFORE any kernel deref — never a nested fault from syscall context, so T-05-06 holds.  Wired into pread/pwrite/errstr/await/fd2path/pipe's buffer paths.

Gate evidence (Harvey `.planning/phases/05-shell-boot-one-command-integration/05-06-boot-r9.log`): `paqfs...` → the forked child execs `/boot/paqfs` → paqfs reads and verifies the WHOLE `/rootfs.img` through the devroot raw node (the `root: <date>` label + sha1 fingerprint print) → rforks its io server (parked on the pipe read — serving) → boot: `version...` → `syscall 40 unimplemented` (the FVERSION wall — devmnt is 05-07) → boot's fatal → clean exits; zero panics, zero `can't exec paqfs`, zero `fatal: pipe`; all five boot-test profiles green through the new fd machinery.

### devmnt + FVERSION/MOUNT + the boot-to-prompt hinge (Phase 5 plan 05-07, D-03's mount half)

r9 is a Plan 9 environment now: per-process namespaces include a MOUNTED 9P tree served by the userspace paqfs server over the connectembed pipe — exactly the donor's shape.  devmnt (`port/src/devmnt.rs`) is the kernel 9P client; FVERSION(40)/MOUNT(46) land in `aarch64/src/syscall.rs`; the hinge gate boots the real chain to the literal `% ` prompt.

- **A mounted tree is a SESSION.**  sys_fversion negotiates over the fd's chan (Tversion — offer 8192, accept the server's lower answer, the donor's nonsense/increase bounds) and parks the `Arc<Mnt>` ON the chan (dat.rs's `mnt` slot — the donor's `c->mux`); `Chan::dup` clones it, so devsrv's posted clone of the boot pipe carries the session to settime's and newns's SECOND mounts of `#s/boot` (fresh Tattach fid each — the session is shared, the attach fids are not).  sys_mount attaches (afid = NOFID — the D-02 no-auth path; FAUTH(10) stays loud-None so nsinit's fall-through runs) and inserts the mount-table entry (MountTarget resolution, pgrp::bind's frozen flag semantics).  namec's DEV_MNT legs dispatch walk/open/read/stat to Twalk/Topen/Tread/Tstat; the close dispatch Tclunks opened chans.  The wire codec is fcall.h + convS2M/convM2S ported (LE writers + a checked reply cursor with the exact-consumption rule); **T-05-13's mntchk discipline** bounds every reply against the negotiated msize BEFORE reading the body and tag-matches it against the outstanding request — protocol failures are loud errstrs (the server's Rerror ename rides the serial log), never panics.  Concurrency this era: ONE outstanding RPC per session (an AtomicBool ownership flag — an MCS lock held across the blocking recv would spin-deadlock a contender in IRQ-masked syscall context); a concurrent attempt errors loudly, never wedges (the donor's tag-multiplexing mountio arrives with virtio-9p).  The transport bound: devpipe's 4096-byte atomic-write ceiling clamps the per-RPC read count to 4072 even at msize 8192 (the donor's iounit clamp with the era's transport binding).  Host tests (`port/tests/devmnt_test.rs`) pin the codec round-trip over a scripted fake server, the msize/tag rejections, the Twalk chaining + Tclunk fid release, and T-05-14's mount-crossing matrix (bind onto the devroot fixture's `/dir`: MAFTER tie-break + fall-through, MREPL shadow).
- **exec crosses the mount** (the hinge's point): sys_exec resolves via namec now (the Phase-4 devroot-only prefix scaffold is retired — D-03's one-way door) and dispatches the byte source by device — DEV_ROOT keeps the 04-04 paqfs demand-paged window; DEV_MNT stages the WHOLE file eagerly via `devmnt::read_all` (syscall context — RPCs block by design there; the trap-context pager NEVER RPCs) into an Arc-shared buffer (proc.rs's `ByteBacking::Mnt`; 16 MiB cap, loud).  exec.rs's `ByteSource`/`ByteBacking` abstraction keeps `data_file_base` semantics identical (the a.out layout is source-independent); fault.rs's page-in reads through `source.read_at` either way.
- **The gate's iterate-discipline caught three real bugs** (run the gate, let the loud line name the gap, implement exactly that): (1) the image had the STAGED init at `/arm64/init` — `build/aarch64/out/` is shared with the staged-init supply chain ("last writer wins", the 05-02 decision) and r9's boot-test bake had re-polluted it; mkimage.sh now asserts the real init at bake time (the real init carries `init: starting /bin/rc`; the staged one `init: r9 EL0 alive`) so pollution fails LOUDLY at bake time, and the staged init's concurrent exec children documented the era's lock-held-blocking-walk limit on a shared pgrp (deferred-items: the namec chain-snapshot fix lands with the first measured concurrent caller).  (2) sys_seek read the WRONG ABI — the aarch64 stub is `_seek(vlong *rv, int fd, vlong offset, int base)` (the 9syscall mkfile's `j=_seek` arm + the donor sysfile.c sysseek's own comment); the kernel reads slots 1/2/3 and writes the result through `*rv` now (05-06's version read slot 0 as the fd — a truncated stack VA — and returned the offset on the wire; its gate never caught it because every exercised seek was bio's in-buffer fast path).  (3) TWO latent kernel-heap bugs in the QuickFit tail path panicked on the FIRST big non-power-of-two allocation (the exec staging buffer): BumpAlloc::try_alloc's parameters were named `(align, size)` while both call sites pass `(size, align)` (align_offset ran on the SIZE), and free_misc's fresh-header arm was inverted (panicked whenever the header malloc SUCCEEDED) — both fixed + a host regression test (`allocator::tests::tail_alloc_big_nonpow2_free_and_realloc`).

Gate evidence (Harvey `.planning/phases/05-shell-boot-one-command-integration/05-07-boot-r9.log`): `paqfs...` → the whole-image fingerprint → `version...` with NO syscall-40 wall (fversion negotiates) → FAUTH's designed `syscall 10 unimplemented` (the D-02 fall-through) → `time...` (settime's mount `#s/boot` onto `/tmp` + stat + the `#c/time` write all succeed) → `init: starting /bin/rc` → `stacksmoke: depth 64 ok, checksum 2088960` (termrc ran it — the rc exec through the post-newns `/bin` union rides devmnt) → `% ` (the literal prompt) → rc exits `"false"` (the cons read's loud -1 — devcons's designed 05-08 stub) → init restarts rc (its `syscall 17 unimplemented` sleep is 05-08's; the proc-table fill is the documented era limit).  Zero panics, zero `can't exec`, zero stale walls; all five boot-test profiles + ureg-check green.  (The Harvey-side 05-07 SUMMARY records the r9 HEAD for this evidence — the phase's D-13 convention.)

### The console read path + SLEEP/ALARM + the interactive gate (Phase 5 plan 05-08, D-06)

The prompt is a conversation now: devcons READS (the 05-07 wall is demolished), the cooked line discipline + consctl are real, DEL posts `interrupt` to the console's foreground note group, SLEEP(17)/ALARM(6) ride the generic timer, and Harvey's committed expect driver proves the whole contract end-to-end.

- **The read path (port/devcons.rs, D-06 — ported from 9k's devcons.c).**  The PL011 RX IRQ handler pushes bytes into its lock-free ring (unchanged); the ring→queue DRAIN happens only in a reader's syscall context (the plan's locking rule, extended: IRQ context never takes the cons INPUT lock).  Cooked mode (default): bytes assemble into a line — 0x08 erases, 0x15 (^U) kills, `\r` is accepted as Enter (the donor kbdcr2nl conversion, riding the assembly), a completed line INCLUDES its newline (Plan 9 cooked reads return whole lines), 0x04 (^D) ends the line unbuffered.  PREAD on `/dev/cons` blocks until a complete line exists (the 04-07 block/wake machinery via the injected ConsHooks — `drain_rx`/`block`/`current`/`post_group`; the set-once registration is the devproc hook idiom).  DEL (0x7f) is NEVER buffered: it discards the in-assembly partial line, posts `interrupt` to the note GROUPS of the console's readers (below), and fails the reading syscall `-1`/`interrupted` — rc's Eintr path discards its parse state and re-prompts.  Raw mode (the new `/dev/consctl` — `rawon`/`rawoff`, mode-word readback; `rawon` completes a pending partial line per the donor's ch=0 marker) passes bytes unprocessed, no DEL interception, blocking only while empty.  T-05-15: the input queue is bounded at 4 KiB, drop-oldest on overrun with a one-line console warning; the IRQ handler never blocks and never grows unbounded.  Documented deltas from the donor's letter: no input ECHO (the typed bytes never re-write to the wire — nothing in D-06 names it, and its absence keeps the gate's output markers unambiguous), no Ctrl-P debugger entry (stays deferred).
- **Note GROUPS are real** (the donor's `noteid` / 9k pgrpnote): every proc gets a fresh note-group id at construction; rfork(RFPROC) without RFNOTEG inherits the parent's group, with it the child keeps its fresh group (9k sysproc.c:183), and non-RFPROC rfork(RFNOTEG) re-groups the CALLER (sysproc.c:82 — init's fexec child does this before exec'ing rc, so the shell's DEL interrupts never reach init).  The console DEL posts to the note groups of the proc(s) reading the console (the blocked waiters ∪ the current reader — the plan's sanctioned scoping for the notepg machinery r9 does not grow this era); the post resolves the readers' noteids and appends to every live proc sharing one (proc.rs's `post_note_group_of_members`).  Delivery rides the unchanged 04-08 return-to-EL0 boundary — and the gate's DEL stage re-proves the 05-01 race fix under the real chain (rc's notify handler catches `interrupt`, sets `interrupted`, NCONTs, and the failed read drives Eintr — no kill, no wedge).
- **The cons-read wake rides the tick** (timer.rs): when the PL011 RX ring is non-empty (a lock-free peek), `proc::cons_input_wake` readies every cons-waiting Blocked proc — PROC_TABLE from tick (trap) context, the reschedule() precedent (the lock is only ever held in IRQ-masked context).  The gate caught a REAL scheduler bug here: `pick_next` skipped the CURRENT proc — but a proc that blocks via sched() REMAINS current while the sched loop runs, so the tick-readied waiter was stepped past and never resumed (the console read deadlocked Ready-but-unpickable; the pipe/await wakes never tripped it because their waker runs in a different proc's context).  The skip is gone; the scan still STARTS at cur+1 (the readied current is picked last — fairness kept).
- **SLEEP(17) + ALARM(6)** (trace-gated: sleep ×42, alarm ×1 in the 05-03 real-chain trace): donor syssleep/tsleep — ms=0 yields (preempt()), ms>0 parks until the tick count passes now+ms (1 tick = 1 ms this era; register-then-block can't lose the wake — IRQs are masked in syscall context); the donor's note-interruptible tsleep is this era's documented limit (a sleeper wakes on expiry only; a posted note queues and delivers at the return boundary).  sys_alarm: per-proc arm/reset/disarm returning the previously-remaining ms; expiry posts the `alarm` note from the tick's `tick_timeouts` (donor alarmkproc's postnote arm).  init's restart loop now sleeps for real (`syscall 17 unimplemented` is gone from the log).
- **THE INTERACTIVE GATE** (`drive-r9.expect`, r9's `gates/aarch64/` since the pin bump of 2026-11-23 —
  in Harvey's `build/aarch64/` when 05-12's smoke grew from it): spawns run-r9.sh interactive and asserts the staged boot (banner → `paqfs...` → stacksmoke → the literal `% `), then the conversation: `echo r9shell7` answers `r9shell7`; a partial command + DEL (0x7f) interrupts WITHOUT killing rc (the re-prompt proves it, and the fresh `echo r9delok` answering proves the partial line was discarded); `exit` → `init: starting /bin/rc` → a fresh `% ` (D-01's for(;;) restart loop end-to-end, riding sys_sleep(1000)).  Presence assertions only, CRLF-tolerant, TCG-sized timeouts, EXIT-trap teardown (process-group kill + the bracket-fixed pkill fallback — provably no qemu survives).  The run-r9.sh launcher's backgrounded qemu spawn was starved of stdin by the shell's POSIX background rule (a non-interactive sh redirects a backgrounded command's stdin from /dev/null — the guest's PL011 RX FIFO stayed empty no matter what was typed); the explicit `<&0` redirect is load-bearing now.

Gate evidence (Harvey `.planning/phases/05-shell-boot-one-command-integration/05-08-drive-r9.log` — the all-pass run; the Harvey 05-08 SUMMARY records the r9 HEAD for it): all stages pass; zero panics; `syscall 17/6 unimplemented` gone; the full boot-test fan (virtexec/virtmulti/virtnotes/virt/virtpanic) + `cargo test -p port` (incl. the new devcons read-path host tests: cooked/raw/DEL/consctl/overrun/blocking) + clippy stay green.

### devproc completion + the D-09 command sweep (Phase 5 plan 05-09, D-09)

The kernel-side surface the milestone needs is complete: devproc serves ps(1)'s data source (D-09), init's `pri 10` write lands, the dispatch table is closed against the 05-03 measured set, and the Harvey expect driver now asserts the full scripted sweep interactively.

- **devproc beyond the note slice** (`port/src/devproc.rs`): the `/proc` root is a directory now — a read emits one stat(5) wire entry per LIVE (non-Moribund) pid, named by the decimal pid (ps's `chdir("/proc")` + `open(".")` + dirreadall shape); a pid dir lists `args/ctl/note/status`; `status` emits 12 whitespace-separated fields in devproc.c's order (name user state + six zero time fields + zero memory + basepri + pri — the field COUNT and order are ps.c's tokenizer contract, zero-filled where r9 has no analog, per the plan's sanction); `args` serves the argv the kernel RECORDED AT EXEC (proc.rs's `Proc.argv` — NUL-joined, ARGV_CAP 256, a documented truncation rule; install_image fills it at EVERY exec, so both the bootstrap and exec_replace paths record; a never-exec'd pid reads EMPTY, never garbage), space-joined at the read per the donor's procargs (the %q quoting is a no-measured-caller era limit); `ctl` accepts `pri N` — parsed and RECORDED on the proc (`Proc.pri`; accepting+storing is the plan's honest degradation: no scheduler priority exists this era) — `private` and `noswap` the same way, and `waitstop` (plan 09-13; the donor's `procstopwait`): the write blocks until the addressed process has EXITED, however it exited (r9 has no stop), one waiter to a process, a writer that comes after the exit answered at once, the waiter woken from `exit_tail` in `post_wait_record`'s critical-section shape (`{x86_64,aarch64}/src/proc.rs`: `proc_wait_stop`, `wake_exit_waiter`; x86_64 in plan 09-13, aarch64 in plan 09-14) — and an unknown verb errors loudly; the 04-08 note path is byte-identical (Pitfall 5 — virtnotes stays green).  The qid scheme is re-encoded `pid*8 + slot` (documented, never-collide; qids are transient kernel internals).  Proc-table data crosses via the injected `ProcHooks` (list/info/set_pri/set_private/waitstop — the set_post_hook dependency-inversion idiom; registered at boot under dev_exec).  `info` LENDS (2026-12-06): it hands a pid's name and arguments to a callback as slices of the process's own, good only inside the call (the arch side holds its table meanwhile), and `status` and `args` are served part by part into the caller's buffer — a stat counts the parts, a read copies them — so a `ps` line's stat and read allocate nothing on the heap (each used to clone the name and the arguments and build the line).  rfork inherits `pri`, NOT `argv` (a fork child's args are empty until its own exec — the plan's truthful-args contract).
- **The process name is one rule on both architectures** (the owner's word of 2026-12-06: names do not go back to a fixed field): the executed file's last element, kept whole up to `KNAMELEN = port::namec::PATHMAX` (16 KiB, a path element's bound) in a `Vec<u8>`, read through `Proc::name_str()`; a name past the bound is cut on a character boundary, so it still reads as itself.  A fork copies the parent's name into its child — one allocation of the name's length, one of a fork's eleven allocations and 64 of its 44,804 bytes for a 64-byte name (the host harness, 2026-12-06), so nothing is built around it.  Until that day aarch64 still held Plan 9's `[u8; 28]` and cut every longer name at 27 characters, where x86_64 had held the path bound since 2026-11-27 (`5f0b9c5`), and both cut at the bound by the byte.
- **`#c/pid`** (devcons's Qpid — the phase's deferred item, this plan's wiring): a read returns the OPERATING proc's pid as decimal ASCII via a devproc-style injected current-pid hook — libc's getpid() resolves, so init's `#p/N/ctl` "pri 10" write names the REAL pid and the designed-degradation warning is GONE from the boot log.
- **namec's `.` accept** (the ps wiring): `.` is the donor devwalk's Accept arm, AFTER the mount consultation — ps's `open(".")` from the chdir'd `/proc` resolves to the devproc union head.
- **Two gate-surfaced fixes** (the iterate-discipline's yield): (1) **mount-table fid aliasing** — namec's redirects bare-dup'd the mount table's DEV_MNT chan, SHARING its server-side fid, so `ls /bin`'s open+close of the redirect Tclunked the TABLE's fid and every later walk from it (ps's exec) Rerror'd; the redirects (the final-component arm, the `.` arm, sys_create's dot arm) now fid-CLONE via `devmnt::clone_chan` (the zero-name Twalk idiom — the donor mntwalk's nwname==0 arm), with a host regression pin (`devmnt_mount_redirect_clones_the_table_fid`).  (2) **the stat-record muid** — the devices' stat(5) records carried THREE strings (name/uid/gid); libc's dirreadall runs statcheck on every record, which walks FOUR (…/muid) and rejects the short record, failing ps's `/proc` read with "empty directory" — devproc's records now carry muid (glenda), and the host test's parser asserts the exact four-string consumption.  (The same three-string shape is latent in devcons/devroot/devenv/devsrv/devdup listings — no dirreadall consumer yet; deferred.)
- **The dispatch table IS the measured set** (the trace-settled closure): verified against 05-03-trace.txt — every measured number has a handler; FAUTH(10) stays loud-None (D-02's designed fall-through); REMOVE(25)/WSTAT(44)/FWSTAT(45)/OSEEK(16) were never measured, so they stay loud-None (the kernel's syscall attack surface is exactly the measured set — T-05-18).
- **THE SWEEP GATE** (`drive-r9.expect`, extended — 05-12's smoke; r9's `gates/aarch64/` since
  2026-11-23): after the echo round-trip it drives `ls /bin` (five word-anchored presence assertions: rc ls cat echo ps), `ps` (≥3 pid-and-name lines incl rc — the captured run shows init/paqfs/rc/ps), `cat /lib/namespace` (the literal `bind -c #e /env`), then the 05-08 DEL-safety and exit→restart stages (kept last — they reset the shell state).  Presence assertions only (D-13), TCG-sized timeouts, EXIT-trap teardown, a fresh capture per run (D-16).

Gate evidence (Harvey `.planning/phases/05-shell-boot-one-command-integration/05-09-drive-r9.log` — the all-pass run at the committed tree; the Harvey 05-09 SUMMARY records the r9 HEAD): all stages pass; zero panics; the only unimplemented lines are FAUTH's designed ×2; init's pri warning is GONE; provably no qemu survives the teardown.  Known-flake note: the extended driver wedged twice in early runs (an input-line-never-completes shape at a prompt read — ~1-in-6 mid-run, never reproducing under the tick-side cons watchdog instrumentation; the cons/note/sched paths are untouched by this plan) — documented as the phase's top debug candidate for 05-12's CI leg (Harvey deferred-items.md).

### The Harvey tree supply and the resolver contract (HARN-07, D-01/D-05/D-21)

Harvey is a locked flake input and its build outputs are read-only store paths; every xtask path that touches them resolves through one resolver, and xtask keeps no built-in default.

- **The per-arch trees.** `harvey-tree-arm64` (plan 01-13) and `harvey-tree-amd64` (plan 01-14) are nix derivations in r9's flake (`packages.<system>.harvey-tree-<arch>` on the Linux systems) that build Harvey's userland from the pinned source. On the Mac the build is dispatched to the registered lima builder (`ssh-ng://r9-lima-builder`, `docs/harvey-supply.md` §2); the source reaches the builder through a fixed-output fetch keyed on the locked rev and narHash, so it never round-trips through APFS. The arm64 tree carries the arm64 libc, the eight smoke members (`build/aarch64/smoke-out/*`), `arm64/include/` and `build/aarch64/netaddr.rc`; plan 01-14 grows the amd64 tree to every tier. Every tree is a store path, so it is read-only by construction, and each carries a `HARVEY-TREE` stamp.
- **The devshell exports.** `nix develop` exports `R9_HARVEY_DIR_ARM64` and `R9_HARVEY_DIR_AMD64` (plan 01-14), each naming that architecture's complete tree, plus `R9_HARVEY_TREE_SYSTEM` (the nix system the realise-on-first-use builds for: `aarch64-linux` on aarch64-darwin and aarch64-linux, `x86_64-linux` on x86_64-linux) and `R9_MKPAQFS` (the host mkpaqfs). The tree variables are lazy — they carry `builtins.unsafeDiscardStringContext` of the derivation's outPath, so entering the shell builds no tree (D-05; S2's A9 proof) — and only `R9_MKPAQFS` is eager. Each export is guarded so a value already set is kept. `R9_HARVEY_DIR` is never exported: it is the manual override only.
- **Resolver precedence (D-21).** `R9_HARVEY_DIR` (manual override, wins when set) > `R9_HARVEY_DIR_ARM64`/`R9_HARVEY_DIR_AMD64` (the flake tree; must carry the `HARVEY-TREE` stamp with the matching `arch=`) > `HARVEY_SRC` (explicit alias, lowest). Empty is unset; a relative value resolves against the workspace root, so `R9_HARVEY_DIR=vendor/harvey` selects the workspace's `vendor/harvey/`.
- **Realise on first use (D-05).** A per-arch value that names a `/nix/store` path which does not exist yet is realised by a printed `nix build <workspace>#packages.<R9_HARVEY_TREE_SYSTEM>.harvey-tree-<arch>`; a printed out path that differs from the exported one is a named error. Nothing else is ever built.
- **The stamp and the read-only check.** `<tree>/HARVEY-TREE` carries `rev=`, `narHash=`, `arch=` and `system=`; a tree of the wrong architecture is a named error, never a downstream surprise. `nix store verify --no-trust <tree>` re-checks the store path's integrity (S1's method), and a tree output contains no case-colliding name and no `~nix~case~hack~` name (HARN-02, D-24).
- **No default path (D-01, D-21).** `xtask/src/harvey.rs` is the one reader: it never probes `../harvey` and never falls back to an implicit `vendor/harvey/`. With nothing set, the named error lists every variable tried and what the tree must contain.
- **The kernel package (unchanged).** `packages.kernel-virt` (`flake.nix`) is the aarch64 kernel artifact Harvey's flake consumes as an input: a sandboxed derivation runs `cargo xtask build --arch aarch64 --config virtshell` under the `rust-toolchain.toml` toolchain, with dependencies vendored from both the workspace and rust-src lockfiles, and installs `kernel-virt.elf` plus the committed `aarch64/lib/virt-gicv2.dtb`/`virt-gicv3.dtb` at their repo-relative paths.

The supply runbook — the Mac builder registration, pin bumps, session overrides, and the attribute names and build commands per host — is `docs/harvey-supply.md`.

### Unsafe-surface elimination (quick task 261103-p64)

The kernel's audited unsafe surface is shrinking to the provably irreducible floor, wave by wave; **`UNSAFE-AUDIT.md` is the canonical inventory** (every remaining site classified `eliminated | encapsulated | floor`, row-for-comment reconciled).

- **Lint gates:** the workspace declares `[workspace.lints.clippy] undocumented_unsafe_blocks = "deny"`; only the gated crates (aarch64 + port) opt in via `[lints] workspace = true` (x86_64/riscv64 are never compiled by the gates and stay opted out — the audit's scope line).  Every remaining unsafe block/impl carries a SAFETY comment — lint-enforced, not honor system.
- **Wave 1 (landed):** all eight `static mut` declarations eliminated (`CURRENT_PROC` → `AtomicPtr`; `CURKSTACK`/`CURFRAME` → `SyncUnsafeCell<u64>` — repr(transparent), so trap.S's absolute symbol references link and operate unchanged, T-p64-05; `SCHED_CONTEXT`/`SCHED_SEEDED`, the allocator's `HEAP`/`ALLOC` → `SyncUnsafeCell`; the dead `USER_PAGETABLE` machinery deleted).  The **`usermem` module** is the single user-memory access point (see the syscall-dispatch section).  The current-proc pointer is guarded by `proc::current() -> Option<ProcGuard>`; the page-table/page/proc `&'static mut` returns are guard newtypes (`RootTableGuard`, `VirtPage4KGuard`) or shared refs.  devmnt's session core rides the Busy-token accessors (`core_mut`/`core_ref`); fdt's internal representation is plain `&[u8]`.
- **Wave 2 (landed):** typed MMIO via `aarch64/src/regblock.rs` (`RegBlock` — register access by offset over a mapped VirtRange; volatile ops only in `io.rs`'s primitives; every driver migrated: virt pl011/gic, raspi3b mailbox/uartmini/uartpl011 — the lock-free PL011 IRQ echo path publishes the RegBlock and takes no lock, virtnotes-proven).  devmnt is unsafe-FREE: the session core rides `mcslock::BusyCell` (the try-enter, never-spin sibling of `Lock` — an MCS lock held across the blocking 9P receive would spin-deadlock an IRQ-masked contender), with msize/version as frozen set-once plain fields.  fdt is unsafe-FREE: `from_usize` removed — the two-pass raw-DTB construction lives at the boot callers as safe `header_totalsize` + `new`.  port's lib.rs carries `#[forbid(unsafe_code)]` on EVERY module except the two named floors (`allocator`, `mcslock`) — a compile-time regression lock.
- **Wave 3 (landed):** the kernel heap's QuickFit is the **index/arena model** (`port/src/allocator.rs`, UNSAFE-FREE + forbidden): header metadata lives in a fixed-capacity side table (4096 + 1024 reserve slots), the free lists/hash chains are `Option<u16>` index chains, and blocks are arena OFFSETS — the only pointer materialization is base+offset at the public API edge.  All 05 review-fix semantics preserved as index equivalents (unlink's head-preserving mid-list removal + no-match-unchanged, the cycle tripwire as a loud panic — pinned by a new cfg(test)-hook test, align_prefix's clamp, free_misc's reserve-slot fallback, BumpAlloc's (size, align) order, realloc's fast-path + copy-then-free).  The named floor is `port/src/globalalloc.rs` (the GlobalAlloc trait surface, the arena-edge `Block::new_from_raw_parts`, `realloc` + its copy, the `Sync` proof) — port has exactly two unsafe-bearing modules (globalalloc + mcslock), everything else forbidden.  asm! consolidation: `asm!` exists only in the floor modules (trap.rs, swtch.rs, vm.rs, pre_mmu, main.rs's boot-entry global_asm!); fault/proc/syscall/exec carry none — the halt (`trap::park_forever`), sched-idle (`trap::idle_wait`), debug-brk (`trap::debug_sync_trap`), cache maintenance + ctr read (vm.rs) are the shared primitives.  The two pin tests pass with byte-verbatim bodies (moved to `port/src/allocator_tests.rs` at the crate root so the module's forbid holds) plus three new tests (tripwire, header-exhaustion, realloc-stress).

### Debug panic config (dev_panic)

`--config virtpanic` is `config_virt.toml` plus `dev = ["panic"]`, which the generic xtask config mechanism emits as `--cfg dev_panic` (no schema change).  It is a **debug artifact, never a default or production configuration**.  The hook sits at the end of `main9`, after all init but *before* `trap::unmask_irq()`, so the panic log is deterministic (zero IRQ interleaving): it prints a start marker and executes `brk #0`, running the real sync trap path above — full register dump, `kernel halted`, clean `wfi` park.  `cargo xtask boot-test --arch aarch64 --config virtpanic` builds the image and asserts the ordered markers (banner → start marker → ≥30 register rows → halt marker) against a captured serial log.

### Virtual Memory

VM initialisation proceeds as follows:
1. Set up the page allocator.  We use a bitmap allocator defined in `pagealloc.rs`.  This makes use of the `earlypages` reserved in the `kernel.ld` linker script.  The 16KiB reserved here allows us to manage 16\*4096\*8 pages.  Each bit represents 4096KiB, allowing us to map 2GiB of RAM.  The allocator assumes everything except the early pages are allocated at first.  This is to ensure we don't mistakenly allocate a page that should not be available (e.g. will be mapped below).
2. Build an initial memory map.  The mapped ranges are per-platform (`base_physaddr()`): virt starts kernel ranges at the linker's `boottext_pa` (`0x40080000`, so the GIC/PL011 MMIO windows never become Normal-cacheable kernel text) and maps kernel text with 4K pages (the load address is not 2MiB-aligned); raspi keeps base 0 and 2MiB pages.  Both map:
   - Device tree DTB
   - Kernel text, data and BSS
   - MMIO
3. We map each of the above ranges according to the defined entry flags.
4. We now mark all the unallocated pages free.

To document:
- The innards of page table mapping.

Future Improvements:
- The page table management code needs to be able to obtain new page frames while updating page tables.  It's simplest to ensure we have at least X page frames pre-mapped, and available in the page allocator.
- Replace the page allocator with something a little more sophisticated with a higher upper bound.
- If the page allocator made use of something like a free list, we could add the early pages to that free list, and avoid the weird hack of marking everything as allocated up front and having to later mark as unallocated.
- Move the page allocator to port.

### The virtio-blk disks (Phase 13, plan 13-01)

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
transport and the device are described under `port` below (`devsd`).  The
storage gate on this arch types Plan 9's own tools at rc's prompt
(`boot-r9-sd`), written before plan 09-14 brought `libstd_r9` to aarch64.

## userland — a program with std

A Rust program using ordinary `std` runs on r9 as a static ELF64
(Phase 9, plan 09-01; the format itself since plan 09-18 — before it a
Plan 9 `a.out` that a converter made).  It is upstream `std` plus an
overlay:

- **The targets** (`sys/src/libstd_r9/targets/{x86_64,aarch64}-unknown-r9.json`):
  `"os": "r9"` — a name rustc accepts and does not know — static, rust-lld,
  panic abort, no native thread-local storage, SSE on x86_64 and NEON on
  aarch64 (`09-01` x86_64, `09-14` aarch64).
- **The overlay** (`sys/src/libstd_r9/overlay/files/std/src/{os,sys}/…`): the r9
  files (29 files: 5 floors, 2 signature directories, 19 `#![forbid(unsafe_code)]`
  files) placed path-for-path over a copy of the pinned `library/`, and
  thirty-three exact-string edits to `std`'s files — twenty-eight a
  `cfg_select!` arm or a dependency line selecting an r9 backend, and five
  (plan 09-13): a join's answer in `thread/lifecycle.rs`, a path's being
  absolute in `sys/path/unix.rs`, and three that put a rendezvous channel's
  packet in the heap (`sync/mpmc/zero.rs`)
  (`xtask/src/std_overlay.rs`; every anchor is
  counted, so a toolchain that moved fails by name).  The backends speak
  Plan 9 syscalls directly (`pal/r9/raw.rs`: on x86_64 number in BP,
  arguments at SP+8, `SYSCALL`, result in AX; on aarch64 number in X0,
  arguments at SP+8, `SVC #0`, result in X0): dlmalloc over `brk` for
  the heap — and, for a layout of two mebibytes or more, whole pages of
  one shared segment (the allocator bullet below, plan 09-17) — `errstr`
  interned for `io::Error`, `#c/urandom` for random
  bytes, key-based thread-locals with a table per thread, descriptors 0–2
  for the standard streams, the `[argc][argv…]` block for the arguments,
  and a socket as a conversation of the kernel's ip device (the network
  bullet below, plan 09-12).
- **The files** (`sys/fs/r9.rs`, plan 09-07): a `File` is a descriptor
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
  is an `fd2path` of `/dev/cons`.  rename, permission and time changes
  are refused — no device of the kernel implements `wstat` — and the
  errors' kinds are read off the kernel's words.  The gate's leg is
  `/bin/fstest` (thirty-two checks) over ramfs, mounted on `/tmp`: the
  chain's own `/tmp` is paqfs, which has no create.
- **The entry point** (`pal/r9/rt.rs`): module assembly, the first byte of
  the text segment (0x200028), calling the C `main` rustc generates.  It
  comes back with `main`'s code — the runtime's start-up hands the code to
  the C runtime on the targets that have one — and the entry gives it to
  `os::exit`, which spells it in the exit message.  Until 2026-12-06 the
  entry fell through to `exits(nil)` there: a program whose `main`
  returned exited with the empty message, whatever it had returned (no
  program had; each exited through `process::exit`, and `wc`'s port found
  it).
- **Threads** (`pal/r9/rt.rs`, `thread/r9.rs`, plan 09-08; `RFSTACK`,
  plan 09-16; the join and the exit, `pal/r9/family.rs`, plan 09-13): a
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
  other join asks the kernel (plan 09-13): `waitstop` on the thread's
  `#p/<pid>/ctl` returns when the thread's process has exited, however it
  went, and the join is `Err` if the last step never came — until the
  plan the join was a rendezvous on the packet, which a thread dying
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
  the pid the program printed, and the family goes on; the last five are
  plan 09-13's — a join answered for a panicked, a faulted and a killed
  thread, and a child's exit and its abort each ending a sleeping thread.
- **Sync** (`pal/r9/futex.rs`, `pal/r9/waiters.rs`, plan 09-09): `std`'s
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
- **Time** (`sys/time/r9.rs`, plan 09-10): `std::time` stands on the
  kernel's two clocks.  `Instant::now` is the processor's time-stamp
  counter (`rdtsc`, `pal/r9/raw.rs`) scaled by the rate the kernel
  publishes in the Tos (`tos->cyclefreq`, read once into a `OnceLock`):
  no syscall, about 20–40 ns under KVM.  `SystemTime::now` is
  `#c/bintime`'s first eight bytes, nanoseconds since the epoch — the
  file opened, read once from its start and closed, three syscalls,
  about 5 µs — in the unix shape (seconds signed), so the day before the
  epoch is one time.  Each panics only when its clock is not there to be
  read: a published rate of 0, or a `#c/bintime` that will not open (a
  process out of its 32 descriptors).  The counter's rate is checked
  where it is used: the gate's leg is `/bin/timetest` (eleven checks) —
  the shortest of five 100 ms sleeps as each clock read it (a sleep can
  only be long: the host's doing), each clock never going back, the
  arithmetic, and a channel's `recv_timeout` and `park_timeout` — and,
  for the kernel's half of the plan, `#c/bintime`'s three writes and
  what they refuse (eleven checks).  What
  a sleep is worth is the kernel's tick's, not the clocks': see **The
  wall clock** below for the two findings this plan left the kernel.
- **Processes, the environment and pipes** (`process/r9.rs`,
  `env/r9.rs`, `pipe/r9.rs`, plan 09-11): a child is a fork and an exec.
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
  is the exit message (D-06): empty is the code 0, a decimal the code,
  anything else a message, read back by `process/r9/waitmsg.rs` (compiled
  on the host too, `xtask/tests/process_waitmsg.rs`).  `Child::kill` writes
  the note `kill` to `/proc/<pid>/note`, and the child ends with that text
  as its exit message.  `std::env` is `/env`: a variable is a file, read
  whole and written by a create, in the environment group the fork copied.
  `io::pipe()` is `pipe(2)`: two 4 KiB queues.  A thread's stack is attached
  with `SG_CEXEC`, so an exec'ing child releases every thread's stack.
  The gate's leg is `/bin/proctest` (sixteen checks), run after the exit
  sweep.  A kill posted at once after the spawn is the child's end since
  the plan's kernel half, landed at the owner's word: the exec resets its
  note machinery before its close-on-exec sweep (it stood after it, and
  dropped 23 of 40 such kills with the old image's notes), and one check
  posts twenty.  Two more answer what the owner asked of a child keeping
  descriptors 0, 1 and 2 alone: such a child spawns and awaits a child of
  its own, and a status's message reaches a file — each stream sent to
  one by the spawner, and the program run from rc with `> file`.  A
  kernel line per exec (`exec: releasing N attached segment(s)`) and
  what a spawn costs are the plan's findings for the kernel
  (`09-11-SUMMARY.md`).
- **The network** (`net/connection/r9.rs` and `net/hostname/r9.rs`,
  plan 09-12): `std::net` works over the kernel's conversations (ip(3)),
  and a socket is one — `TcpStream`, `TcpListener` and `UdpSocket` each
  hold the descriptors of a conversation of the kernel's ip device,
  reached through the floors and nothing else.  `/net/<protocol>/clone`
  when the name space has it, and the kernel's own `#I0` when it does not
  (the chain image has no `bind` and attaches nothing at `/net`, so a
  program that finds no `/net` is not refused for it).  `clone` opened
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
  and answers `r9` while the kernel has no such file.  The gate's leg is
  `/bin/nettest` (fifteen checks), after the process leg, on a loopback
  venue the gate sets through `#I0` first.  The plan found two defects in
  the kernel, each observed in a held guest before it was touched
  (`09-12-SUMMARY.md`): devip's blocking loops registered smoltcp's
  one-shot waker after their last look, so a delivery on another CPU in
  between woke nobody (a TCP read slept on a FIN it had); and x86_64's
  net sweep was handed the tick count against a deadline in
  milliseconds, so it came ten times late.  Both are the plan's kernel
  half, landed at the owner's word.
- **The allocator** (`alloc/r9.rs`, plan 09-17): a layout of two
  mebibytes or more is whole pages of one segment of the `shared` class,
  `segattach(2)`'d with `SG_CEXEC` at a process's first allocation —
  before it has a thread, since the kernel shows an attached segment to
  the process that attaches it and to the forks made after it, and a
  thread is a fork.  The class is one page map for every holder: a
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
  `examples/r9-9p`, plan 09-19): `std::os::fd` provides upstream's
  `OwnedFd`, `BorrowedFd` and conversion traits over the kernel's
  descriptor numbers (a `dup` is a value copy of `Chan`, so offsets part
  after `try_clone`); `std::os::r9` exposes `bind`, `unmount`, `mount`
  (via a five-argument syscall wrapper), `rfork_self` (`RFPROC` stripped),
  `post_service` (the donor's `postfd`: `/srv/<name>`, 0600, `OCEXEC|ORCLOSE`,
  decimal digits alone), `OpenOptionsExt`/`PermissionsExt`, and
  `fork`/`wait`/`WaitMsg` — `fork` takes a closure `FnOnce() -> !`, and
  the child detaches its parent's shared allocator arena via
  `alloc::left_the_parent()` before any child code runs.  `os/fd` and
  `os/r9` are the overlay lint's two signature directories (D-22: `unsafe
  fn` declarations under `#![deny(unsafe_op_in_unsafe_fn)]`, no unsafe
  operations, no new floor module).  `examples/r9-9p` is a
  `#![forbid(unsafe_code)]` library beside `cmdlib` implementing the
  9P2000 message codecs, stat records, framing and a synchronous `serve`
  loop over `Handler`, pinned against Harvey's C as compiled.  The gate's
  leg is `/bin/srvtest` (leg 4k, 28 checks), mounting a Rust 9P server
  on `/mnt` and reading and writing 64 KiB each way through `std::fs`.
- **A port's shape** (2026-12-06, the backport plan's Initiative 3): a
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
  `quote_rc`, each pinned against Harvey's C.  `examples/wc` is the
  first tool: its counts are Harvey's own `wc`'s — the lead byte says
  how long a sequence is and those bytes are taken whether they spell a
  rune or not, so a sequence that spells none is one bad rune; a
  sequence the input ends inside is nothing; a space is `isspacerune`'s
  (Unicode 6.2.0's tables: two characters more than today's white
  space) — checked against that C compiled for the host over every
  scalar value, every lead byte and every byte pair, and 400,000 random
  inputs, with no difference.  Its pins are the host's; its legs in the
  std gate are the guest's, and since the shell returns the core's
  `ExitCode`, they are the entry's too.  A call r9 alone has — a raw
  syscall, a control file — stays in the shell or in a module of its own
  behind `cfg(target_os = "r9")`, handed to `run` the way the streams
  are.
- **`factotum` — the first real consumer of `libstd_r9` and `r9-9p`**
  (`examples/factotum`, plan 06-01, `USER-05`, Phase 6 D-03): follows the
  pure-core / thin-shell split.  The core (`src/lib.rs`, `#![forbid(unsafe_code)]`,
  zero crates.io dependencies, listed in `USER_CORES`) implements FIPS 46-3 DES,
  Plan 9's 7-byte-stride overlapping `encrypt`/`decrypt`, `passtokey`, `des56to64`,
  SHA-1/HMAC-SHA1, Plan 9 `enc64`, `mkcap`, the `libauthsrv` wire structs,
  `Nvrsafe`, `/net/cs` + `/lib/ndb/local` auth-server lookup, attribute lists,
  the keyring, `pass`, `p9sk1` (client/server/`speakfor`/`mkserverticket` fallback),
  `p9any` (v1 server + v1/v2 client), the `rpc`/`ctl` state machine, and
  `FactotumFs<E: Env>` over `r9_9p::Handler` — oracle-pinned against Harvey's C
  as compiled (140,920 crypto/wire cases and 22,094 protocol/RPC commands,
  0 differences).  The thin r9 shell (`src/main.rs`) holds the crate's single
  `unsafe` block (calling `std::os::r9::fork` while single-threaded): it opens
  `#¤/caphash`, creates `io::pipe()`, posts `/srv/<svc>` (`0666 | OCEXEC | ORCLOSE`),
  forks the daemon child (`RFNAMEG | RFNOTEG`, `#p/<pid>/ctl` `private` + `noswap`,
  `r9_9p::serve`), mounts `/mnt` `MBEFORE` in the parent before exiting 0 so `rc`
  scripts immediately see `/mnt/factotum/*`.  Replaces Harvey's `/amd64/bin/hfactotum`
  across all four x86_64 manifests (`cpu`, `auth`, `services`, `tier`), and
  plan 09-14 stages and boots it on `aarch64` `bootfs` (with `factotumtest`'s
  `p9any-p9sk1-tcp-authsrv` empty-cap check remaining open before `USER-05`
  is ticked).  Exercised by `examples/factotumtest`
  (std gate leg 4l, 12 checks; 355 stages total on x86_64) and live end to end by
  real `drawterm` (`p9 rc4_256 sha1`) -> `cpu -R` -> Rust `factotum` -> `#¤/caphash` /
  `#¤/capuse` -> `rio` in `cargo xtask gate`.
- **The build** (`cargo xtask std`): the overlay applied to
  `target/std-overlay/library`, `cargo rustc -Zbuild-std=std,panic_abort
  -Zbuild-std-features=compiler-builtins-mem` against it (the sources named
  by `__CARGO_TESTS_ONLY_SRC_ROOT`), the link layout `ld/x86_64-r9-user.ld`
  passed to the final crate only — `--bin <program>`: the arguments after
  `--` reach one target, and a port is a library and a binary — and,
  until plan 09-18, `xtask/src/elf2aout.rs`, the ELF's code and read-only
  data from INITTEXT as the text, the data on the 2 MiB boundary the
  kernel maps it at.  Since plan 09-18 the ELF64 the link leaves is the
  program (`target/std/<arch>/<program>.elf`, its symbols and no DWARF),
  which the kernel loads itself — the last subsection below.
  cargo hands rustc `--cap-lints allow` for every crate `-Zbuild-std`
  rebuilds, so the build runs the xtask binary as `RUSTC_WRAPPER` and
  takes the cap off the `std` crate's command alone: the overlay's
  `#![forbid(unsafe_code)]` and std's own crate attributes are enforced
  (until plan 09-07's repair they were declarations).  The SAFETY-comment
  rule — clippy's lint, which cannot reach there — is a `cargo xtask
  test` check over the overlay (`xtask/src/overlay_lints.rs`).
- **The image**: a manifest `rust` entry with no `replaces` is a new
  member (`xtask/manifests/amd64/chain.toml`, `/amd64/bin/rhello`); the
  assembler builds what such an entry names before the bake, and the
  provenance check requires it to be an std build's artifact under
  `target/std/`.  A `rust` entry with `replaces` stands in for a Harvey
  tool (`/amd64/bin/wc`, the first): the Harvey tree has a file at the
  path, so a new member there is refused; the stand-in is built by the
  same step when its artifact is under `target/std/`, and its bytes must
  differ from the Harvey artifact's.  The chain image never staged
  Harvey's `wc` — the images that use one (`net`, `smpstress`,
  `services`) are other manifests — so it gains a `wc` and no gate's
  `wc` changes.  Since plan 06-01, `compare_members` (`--compare-reference`)
  accepts a `source = "rust"` entry with `replaces` when its kind and mode
  match the reference entry, printing `r9-replaced:`; `/amd64/bin/hfactotum`
  in `cpu`, `auth`, `services` and `tier` is the first live swap.

## userland — what the std needs from the kernel (Phase 9, plans 09-02 to 09-05)

Four kernel plans stand between the first std program and the backends
that follow (09-07 to 09-12).  Each is gated in the std gate
(`gates/x86_64/std-r9.expect`, the flake app `boot-r9-std-x64`) and on
aarch64 in its smoke gate; since plan 09-13 the std's own suite holds the
same behaviour in the suite gate (`gates/x86_64/std-suite.expect`), and
two of this phase's kernel fixes are pinned there by behaviour.

- **The exit sweep** (09-02 x86_64, 09-03 aarch64).  A process table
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
  its stack (`aarch64/src/kstack.rs`: `MAX_PROCS` windows of 32 KiB,
  mapped when the process is built, unmapped at the reap).  The std gate
  forks 2,176 processes in one boot on a 2,048-slot table (aarch64's
  smoke gate: 640 on 512).
- **The wall clock** (09-04).  x86_64 reads the mc146818 RTC once, at
  boot, right after the timer (`x86_64/src/platform/q35/rtc.rs`: ports
  0x70/0x71, the update-in-progress waited out, the fields decoded as
  status register B declares them, the century register where it holds
  one and the 19xx/20xx rule where it does not) and anchors the epoch to
  the TSC: `nsec()` is the anchor plus the counter's nanoseconds.  The
  timer publishes the TSC rate it measured, and exec writes it into
  `tos->cyclefreq` (Tos offset 40).  `#c/bintime` (`port/src/devcons.rs`)
  is 24 bytes — nanoseconds, ticks, the tick rate — in the processor's
  native byte order (the owner's D-11; the donor's manual page alone
  says big-endian), whole numbers only, a read leaving the offset alone;
  the three writes of cons(3) are served since plan 09-10 (D-12, D-15):
  a set, a trim over a period, the clock's rate — the hostowner's, asked
  at the write-open and again at the write.  Behind both architectures'
  clocks is `port/src/tod.rs` (the donor's `port/tod.c`): an anchor, the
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
  `std::time` was built on them (plan 09-10): the nanosecond clock
  (`nsec()`, and so `Instant` and `SystemTime`) runs at the host's
  rate to within the measurement's half per cent, but stands a whole
  second behind it — the anchor takes the RTC's second without the
  fraction of it already gone, and in QEMU the emulated second's
  boundary is itself a little late (0.3–1.3 s behind, over fourteen
  boots); and the kernel's tick is not worth its 10 ms: `sleep(N)`
  wakes at a tick boundary, so it returns up to one tick early, and
  under KVM the TSC-deadline tick is re-armed from the handler's entry
  rather than from the last deadline, so each tick is longer by its
  own interrupt latency (ten ticks 101.1–101.5 ms; fifty took 504–507
  ms of the host's clock).  Nothing sets the clock or re-arms the tick
  differently yet; both are the owner's to weigh (`09-10-SUMMARY.md`,
  "Findings for the kernel").
- **Attached segments** (09-05): `segattach`(30), `segdetach`(31) and
  `segfree`(32) on both architectures, by the owner's D-04.  The
  syscall takes five arguments — `(attr, class, va, len, fd)` — with
  `len` the whole 64-bit slot, so `#G`'s blobs and `r9sl`'s guest RAM
  pass 4 GiB; `fd` is -1 for the anonymous classes and is refused
  otherwise, until a file-backed class (06-11's ring) takes it.  The
  arithmetic — the classes `memory` and `shared`, `SG_RONLY` and
  `SG_CEXEC`, `va` rounded down and `va + len` rounded up, the overlap
  test, the hole search for `va` 0 from the stack segment's base
  downward, exec's division of the list — is `port/src/attach.rs` (lifted by D-14).  `Segments.attached` holds at most sixteen segments.
  A record in the mapping log names its own leaf (`Attached` or
  `AttachedReadOnly`), so the first touch, fork's copy arm and exec's
  re-map all map a read-only segment's page read-only without the list;
  the pages are demand-zero and anonymous — never cached, never evicted.
  A write to a present read-only attached page kills the writer by name
  ("write to a read-only segment"); a kernel write into one through a
  syscall buffer is refused.  `SG_RONLY` is the segment's, whole: a
  guarded stack is two adjacent segments, a one-page read-only one at
  the foot.  Fork shares a shared-class segment's resident records by
  frame and copies every other attached record.  **A shared-class
  segment is one object with one page map** (09-05b, `sharedseg.rs` on
  each architecture; the donor's `Segment`): the attached list's entry
  carries a handle (`SharedId`: a slot and its generation), the slot
  holds a `ProcLog` from a page's offset to its frame, and a page appears
  at its first touch by whichever holder touches it — the fork costs the
  pages resident in the parent, never the segment's size (until 09-05b
  the fork materialised the whole segment, and on a 1 GiB guest a 2 GiB
  segment could not be forked).  The frame is counted in `SHARED_PAGES`
  (an ordered map since D-17): the segment one reference, each mapping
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
  to grow into a segment.  On the wire `attr` is an `int` and `len` a
  `ulong` — 32-bit in Plan 9 C on every architecture, the slot's upper
  half garbage — so both are masked (`fcb52eb`).
- **The page cache's clock** (17-01): a victim is chosen by a clock over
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
- **Swap at 4 KiB** (17-02, `MEM-20`..`MEM-23`): anonymous memory (private
  `Data`/`Bss`/`Stack`/`Tos`, RFMEM-shared `Data`/`Bss`, and `SharedSegment`
  pages) pages out to a compressed LZ4+CRC32C pool in RAM and comes back byte
  for byte on both x86_64 and aarch64.  Four portable safe modules carry the
  machinery under `#![forbid(unsafe_code)]`:
  - `port/src/kproc.rs` (`MEM-20`, D-05/D-16): the general kernel-process
    primitive (`kproc_create` lifted out of `dev_churn` on both arches,
    printing `kproc: pager pid=2` at boot) and one block/wake/timed-sleep hook
    registry shared with `devpipe`.
  - `port/src/smp.rs` (`MEM-23`, D-08): zero-IPI generational TLB epochs
    (`request_epoch` bumps `SHOOTDOWN_SEQ` + `FULL_FLUSH_SEQ`, flushes locally,
    and returns without IPI; remote CPUs ack on CR3/`TTBR0_EL1` reload or on
    their timer tick/lock poll).  Explicit unmaps retain eager
    `request_shootdown` (which drains any pending local epoch before advancing
    its own ack).  Mapped clean page-cache frames reclaimed by the pager wait
    in a 512-slot pre-allocated `Quarantine` ring until `epoch_passed(seq)`
    and are drained by the pager and CPU 0's tick.
  - `port/src/swapindex.rs` + `port/src/swap.rs` + `ds/src/lz4.rs` (D-02/D-07/
    D-11/D-12/D-19/D-20): D-19 lock ranks `SwapStore = 55`, `SwapIndex = 56`,
    `PageOut = 57` (strictly between `ProcTable = 50` and `RunQueue = 60`,
    never nesting).  `SwapIndex` holds `SwapHandle` / RFMEM `Resident(pa)`
    entries in a `GrowingTpht` backed by non-evicting frames (`ArchFramesNoEvict`)
    with lock-free lookups, keyed by `AnonKey` (`SharedId` for shared segments;
    dual `SpaceId` on `Proc` — `private_space` for `Stack`/`Tos` and private
    heap, `shared_data_space` allocated lazily on first `rfork(RFMEM)`).
    `Lz4ZramPool` packs 4 KiB pages compressed by `ds::lz4` (safe Rust,
    ~1.8 GiB/s encode, ~1.7 GiB/s decode on host) plus a 4-byte hardware
    CRC32C trailer into 64 KiB (16-frame) arenas across 14 size classes (capped
    by `zram=<size>` or D-20 machine-class defaults), with a `BlockSwapDevice`
    hook seam answering `swap: no block device` until Phase 13.
  - `port/src/pageout.rs` + `{x86_64,aarch64}/src/swap_arch.rs` + `#c/swap` in
    `port/src/devcons.rs` (`MEM-21`, `MEM-22`): the background `pager` kproc
    runs Pass A (second-chance clock via hardware `PTE_A` on x86_64 and
    software Access Flag `AF` faults on aarch64, D-10 heavy-tier first, marks
    `evicting` in a 35-bit banded `VpnSet`, clears leaves while keeping
    `mapping_log` intact) → one `request_epoch()` → Pass B (compress, index,
    commit `evicting -> swapped`, free physical frames immediately; faults
    hitting an evicting page cancel Pass A and restore the leaf).  Faults under
    pressure self-reclaim up to 32 count-1 own private pages (local
    `invlpg`/`tlbi vae1is`, zero IPI/epoch) before waiting briefly for the
    pager and dying with the exact D-13 death string (`out of memory: zram full`
    or `out of memory: nothing to page`).  Non-RFMEM forks alias swapped
    handles in `SwapAliases`; exit, `exec`, segment release, and `segfree`
    drain their spans to zero stored pages and zero arenas.  On aarch64,
    zram copies use boot-pre-mapped `SWAP_ALIAS_VA` (zero `KERNEL_VM` lock) and
    inactive user table walks switch only the calling CPU's private `TTBR0_EL1`
    so every user root table's slot 511 remains permanently self-recursive.
    `#c/swap` serves the donor's 7-line status block plus `zram:` and `pager:`
    lines and r9's memory counters (`evictor:`, `palloc.hash:`,
    `palloc.pool:`, `blocks` — `#c/sysstat`'s until 2026-12-04, when that
    file took Plan 9's shape: a line per processor, ten numbers, 0666, a
    write resetting the counts), accepts idempotent `"start"`, and
    refuses decimal fds after an `iseve()` check.
- **The take** (17-03, after its records: `d36ad34`, `6fd3f24`, `aa46221`,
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
- **The 2 MiB block class** (17-03, `MEM-24`, D-06/D-14): a dense shared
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
  - Adaptive promotion (D-14): `PROMOTE_THRESHOLDS = [64, 128, 256, 384,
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
  - Whole-block swap (D-06): Pass A marks the block record `evicting` under
    the window's base vpn and clears every holder's block leaf; Pass B
    compresses the 512 units into one pinned 4 KiB *handle-table frame* of
    512 handles, puts one `SwapEntry::HandleTable` in the index for the
    window, takes the record and frees the block once.  Page-in takes a
    fresh block — none free: the fault pages out another block, its own
    segments' first (`page_out_one_block_for_self`, D-10), and with none
    anywhere dies `out of memory: no 2 MiB block` (D-13) — decompresses the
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
    outlive its frame (plan 17-03's summary, the crash).
  - The attached list and the emptied table (after 17-03's records): a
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
- **TCP and UDP over IPv6** (09-06): every socket is built in both
  families from the conv's 16-byte addresses — tcp's connect and its
  listen pop, udp's bind, write, receive and headers-mode prefix — so a
  v6 remote connects, a v6 call is accepted, and a v6 datagram goes and
  comes (until this plan only the icmpv6 leg spoke v6).  findlocalip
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
  `stdsuite`, plan 09-13): one libtest target, a member of the chain image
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
  `sys/src/libstd_r9/upstream/RESULTS.md`.  The gates
  `boot-r9-std-suite-x64` (plan 09-13) and `boot-r9-std-suite-a64` (plan
  09-14) hold every binary to a pin
  (`xtask::std_upstream::PINS`: rc's status and libtest's counts): the
  suite's 137 tests pass on both architectures, and 28 of 28 upstream
  binaries hold on both (461 passed / 3 failed on x86_64; 460 passed / 3
  failed on aarch64, where x86-only `run-time-detect` is pinned 0; 29 of 29
  binaries held under KVM/HVF and TCG).  A join is `#p/<pid>/ctl`'s `waitstop` — the donor's
  `procstopwait`, returning at the exit on r9, where there is no stop (on
  both x86_64 and aarch64 since plan 09-14); a
  program's exit posts `kill` to its threads and, where one is left
  (parked in `rendezvous(2)`, where the kernel's note does not reach, or
  never named by a spawner the `kill` took first), closes the program's
  descriptors itself.  Building the suite found four defects of the
  kernel's on the one descriptor table a family's threads share, each
  fixed with its red kept: `pipe(2)`'s pair under one lock, `fstat`,
  `fwstat` and `seek` riding a reference, the last sharer's claim in one
  step (`Arc::into_inner`), and `await(2)` taking a note
  (`09-13-SUMMARY.md`).

### The image table and native ELF64 (Phase 9, plan 09-18)

The owner's word of 2026-12-06 reversed the `a.out`-only decision: the
Rust userland executes as ELF64, and the kernel loads it itself.  Plan
9's `a.out` stays for Harvey's binaries; both come through one table.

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
  disambiguator differs, and the file with it (`09-18-SUMMARY.md`,
  finding 11).  `symbolize` reads each file's own table.

## x86_64

### The virtio-blk disks (Phase 13, plan 13-01)

`platform/q35/pci.rs`'s PCI walk takes both virtio-blk ids — the transitional
`1af4:1001` and the modern `1af4:1042` — into four discovery slots, and the
bind is a disk at a time: the BAR the firmware assigned, kept, sized and read
back, or moved by the `blkbar=<address>` boot token with the memory decode off
across the move's two writes (a BAR written low half first answers between the
two writes at its old high half over its new low one — on one gate's machine
that address was the NIC's, and QEMU left; `13-01-SUMMARY.md`); the
capabilities' extents held to the BAR; the features negotiated and printed;
the cache decided; five pages for the queue; the notify's reach; the driver
ops published to `port`'s `devsd` (below); and one IDT vector (`0x22`) for
every disk, each GSI routed by `ioapic::enable`.  `sd` in
`lib/config_q35churnshell.toml` carries the device in every gate kernel of
that profile, and a disk-less boot is legal.

## riscv64

## port

`port` is where all the shared subsytems are defined.

### console

`console.rs` is the kernel's two print paths and the lock each takes: `print!`/`println!` for THREAD context and `iprint!`/`iprintln!` for INTERRUPT, exception-dump and PANIC context — Plan 9's `iprint`, in the shape the donor `r9os/r9` keeps it (backported 2026-12-06 from the owner's backport plan, Initiative 1, as the tree had it).  One lock, `PRINTLOCK`, is held across a WHOLE formatted call: the default `fmt::Write` calls `write_str` once a piece (each literal and each formatted argument), and with the lock taken a piece two CPUs' lines interleave mid-line — first seen when the x86_64 `-smp 2` boot began running processes on both CPUs, and every gate marker is a line.  The other, `IPRINTLOCK`, belongs to `iprint!` and is only ever TRIED — once without a clock, for at most `IPRINT_WAIT_US` (100 ms) with one — then the report prints anyway; `iprint!` masks interrupts for its whole length, never takes `PRINTLOCK`, and allocates nothing.  So a CPU wedged inside a `print!` (it holds `PRINTLOCK` for good) cannot silence another CPU's panic, and a CPU that panics INSIDE a `print!` still reports — through one lock its own report waited on that holder for good (seen in a guest on both architectures: with the panic handler through `println!`, the wire ends at the half line; through `iprint!`, `panicked at …` and the message follow it).  The lock order: both are leaves (a uart's `putb` takes no lock above its own register access) and the uart cell's lock is held for the copy of a reference alone — no path holds one print lock while taking the other.

Three rules.  **No `Display` or `Debug` implementation prints**: `print!` does not re-enter (a `print!` made while formatting inside a `print!` waits on `PRINTLOCK` for its own holder; the panic handler prints through `iprint!`, so a formatting panic is still reported).  **`print!` in an interrupt handler is a panic**: each architecture marks its handler — `port::console::enter_interrupt` at `dispatch_irq`'s start and `leave_interrupt` after the EOI, before `preempt()`, which may switch away — and from the mark to the EOI the path is `iprint!`: the stray-interrupt line, the tick's line, virtio-net's four, the panic handler, the exception dump.  The mark is a depth (an aarch64 entry from EL1 leaves the interrupt mask as it found it, so one handler can be taken inside another): one relaxed add and one relaxed subtract an interrupt, on a slot only its own CPU touches.  The scheduler's continuation (`sched: switch`, the wedge dumps) runs past `leave_interrupt`, on the scheduler stack with interrupts masked and locks taken — thread context to the tripwire, and it keeps `print!`.  **An `iprint!` in a live interrupt handler stays short** — under 80 bytes (a byte is 87 µs at 115200 baud), since interrupts are masked for its whole length; multi-line dumps belong to fatal traps and panics, where nothing is left to delay.

`ConsoleClock` (`set_clock`, a publish-once cell like `port::smp`'s hooks) is the architecture's monotonic microseconds or `None` — the TSC at the rate the timer was armed with on x86_64, CNTPCT_EL0 over CNTFRQ_EL0 on aarch64's virt — read without a lock; `None` (before the timer's init, after one that failed loudly, on any other platform) makes `iprint!`'s wait one try.  Seven pins at the crate root (`console_tests.rs`, over a fake uart that tags every byte with its writer): a report through a wedged print, four printers' 800 lines whole (the pin has teeth: the trait's default, a lock a piece, tears them), the interrupt path masked for its length and restoring the caller's state, one try without a clock, the bounded wait (a 1 kHz clock: a try a read, the bound to the read), the tripwire, and its depth.

### devcons

`devcons.rs` is `#c`.  Since plan 13-01's deferred item 3 (2026-12-08) it serves a thirteenth file, `sysname` (0664) — the donor's (`9/port/devcons.c:623`): a read is the stored name, 0 bytes while none is stored; a write stores it — to the first NUL, a trailing newline dropped, each write replacing what was stored, a write of 256 bytes or more (or of none) refused `bad arg in system call`; it opens to read for anyone and to write for the hostowner alone.  `init` reads it for its password prompt (`cmd/init.c:61`), and had failed on every boot (`init: can't open #c/sysname: namec: does not exist`).

The error string itself is `port/src/errstr.rs` (the section on the namespace core, above): ERRSTR(41) is the donor's swap since the same day.

### fdt

### mcslock

### paqfs

`paqfs.rs` is a `no_std` reader for Plan 9 paqfs/bootfs images (Harvey `sys/src/cmd/paqfs/` is the producer + reference reader), over a memory-resident `&[u8]` — the initrd root-fs format.  It parses the 44-byte header (magic `0x529AB12B`, small form only), the 28-byte trailer (magic `0x6B46E688`, root DirBlock offset; the sha1 is not verified), and 12-byte block headers (magic `0x198A1CBF`, type Dir/Data/Pointer, encoding NoEnc/DeflateEnc).  NoEnc payloads are always blocksize bytes on disk; DeflateEnc is raw RFC 1951 inflate (`miniz_oxide`, output hard-capped at blocksize), and every block's adler32 header field is checked against the DECODED payload — note Harvey's libflate `adler32(0, …)` is the seed-0 variant, reproduced via `adler2::Adler32::from_checksum(0)`, not the RFC 1950 seed.  The API is stateless-per-call (`open_image` / `read_block` / `root_dir` / `read_dir` / `walk` / `read_at`): no statics, no locks, all offsets bounds-checked before slicing, every failure a typed `Err` — reentrant by construction so the future demand-fault handler can call it in trap context.  Host tests (`port/tests/paqfs_test.rs`) verify byte-level against the committed mkpaqfs fixture `port/tests/fixtures/probe-tree.paq` plus a synthetic in-test image, including corrupt-input negatives.

### virtio

`virtio.rs` is r9's from-scratch, unsafe-free virtio 1.x modern transport (Phase 7, D-01/D-02): the PCI capability model (§4.1.4), the §3.1.1 feature-negotiation state machine, and the split-virtqueue ring index model with explicit, test-proven barrier discipline (§2.7.13/§2.7.14).  virtio-net is the FIRST consumer (the driver lands in 07-06); nothing in the module is net-specific beyond the 12-byte header model, so virtio-blk/virtio-rng plug into the same machinery later.

**Provenance (D-01, the NETDRV-02 in-repo record):** the transport is written from scratch as `port/src/virtio.rs` — deliberately NOT the `virtio-drivers` crate.  The rationale is control and audit: full control over ring semantics and negotiation order, zero external unsafe surface, matching the maximal-unsafe-elimination ethos (UNSAFE-AUDIT.md; `undocumented_unsafe_blocks = "deny"` across the gated workspace; the module itself carries `#[forbid(unsafe_code)]` like every non-floor port module).  Stale-caveat note for the record: the milestone research's VERSION_1 concern against the `virtio-drivers` crate was resolved upstream (accept-if-offered merged 2025-09, crate ≥ 0.12.0 viable), so the override stands on the control/audit grounds, not on the caveat.  **Reversibility: costly** — the ring/transport machinery underpins devether now and virtio-blk/rng later; switching crates later means re-homing all ring code behind the same internal API.

**Provenance (Phase 8 D-01, the NETIP-01 in-repo record — recorded together with the virtio decision above, per D-04):** the TCP/IP protocol engines are **smoltcp 0.14 behind a hand-built devip ABI** — deliberately NOT a staged Rust port of `sys/src/9k/ip`, and NOT a hybrid.  The `/net` file ABI is hand-built either way (the phase research's decisive finding: the file tree IS the contract — libc `dial()`/`announce()`/`listen()` are pure file I/O); smoltcp replaces the TCP/UDP/ICMP/ARP/ND machinery (Reno, timers, reassembly) with maintained, upstream-tested, `no_std` safe-Rust code.  This DIVERGES deliberately from the virtio axis's from-scratch call recorded above: the virtio axis was transport machinery (small, auditable, worth owning); the TCP axis is a correctness-sensitive protocol engine where upstream test coverage is the point — the opposite answer on the same adopt-vs-write axis, chosen for the opposite reason.  Supply chain (D-02): a crates.io pin (`smoltcp = "0.14.0"` in `port/Cargo.toml`, default-features off, locked feature set — no `socket-dhcpv4`, no cubic, no slaac, no segmentation-offload) plus the committed `Cargo.lock`; the lockfile hashes and the flake's importCargoLock vendoring are the supply-chain record.  MSRV 1.91 is cleared by r9's pinned nightly-2026-01-30 (1.95.0-nightly); the 0.14.0 no_std compile probe ran green 2026-11-05 for BOTH the host and `aarch64-unknown-none` with exactly the locked feature set (phase 08 RESEARCH.md; Package Legitimacy Audit all-OK).  **Reversibility: costly** — the devip↔smoltcp seam (event surface, socket-waker wakeups, neighbor-cache-as-`/net/arp`, Device adapter over devether) underpins every protocol gate; switching to the port later means re-homing all protocol engines behind the same file ABI.

The negotiation is modern-only (D-03): VIRTIO_F_VERSION_1 required (absent → loud reject, the device left FAILED), and the accepted feature mask is exactly MAC(5) | STATUS(16) | VERSION_1(32) — zero offloads; MRG_RXBUF/CSUM/EVENT_IDX are never accepted, not even transiently (Pitfall N6), and the negotiated-mask print at bind is the audit line.  The ring is the allocator.rs index/arena idiom re-expressed: a descriptor index pool, two-descriptor chains (header desc NEXT-flagged to the payload desc; RX both device-writable, TX neither), avail pre-linking (each slot permanently names its chain head, so posting = idx advance), and used-drain with slot recovery — pure safe Rust over two narrow volatile seams (`CommonCfg` for the config registers, `RingMem` for ring memory + the notify register; the arch side implements both in 07-06).  Barriers are `core::sync::atomic::fence` (Release → `dmb ish`, Acquire → `dmb ishld` on the pinned toolchain — no new asm!, no unsafe), placed at the spec's publication/acquire points and PROVEN by test: the crate-root `virtio_tests` module drives the state machines over Vec-backed mocks recording operation ORDER, so the barrier sandwich and the §3.1.1 step order are asserted as sequences, not vibes.  The device is untrusted input (V5): used-ring id/len are validated before anything indexes or sizes by them (id < qsize and even; 12 ≤ len ≤ capacity) — r9's first DMA-capable device boundary.  The boot-order contract the arch side follows (queue_enable LAST per §4.1.4.3.2; DRIVER_OK before any notify per §3.1.1) is pinned in the module header and the queue-setup test.

**virtio-blk since plan 13-01 (Phase 13).**  The transport took its second consumer without moving the NIC's bytes: `negotiate_with(cfg, want)` is the one §3.1.1 machine with a caller's mask, and `negotiate` — the NIC's — calls it with the net mask (pinned register for register).  Beside the net `Ring`, which is untouched, `BlkQueue<M: RingMem>`: one request slot as a three-descriptor chain — the 16-byte header, one data descriptor of 1..8 whole sectors, the status byte — published in §2.7.13's order and retired in §2.7.14's; a used entry must name the chain's head and carry the status byte alone or, for an IN, the data and it, and the status byte is seeded 0xFFFF, so a completion the device wrote nothing into cannot read as OK.  The mask is VERSION_1, FLUSH, CONFIG_WCE and RO when offered; no indirect descriptors, no EVENT_IDX, no BLK_SIZE, no DISCARD.  The module is `#![forbid(unsafe_code)]` still; its pins are `virtio_blk_tests` at the crate root.

### devsd

`devsd.rs` (Phase 13, plan 13-01; STOR-14) is the disk device, `#S`: a semantics port of Harvey's `sys/src/9/port/devsd.c`, read whole, each rule cited to its line.  The tree is the donor's flat one — `sdctl` (0644, reads empty, refuses every write), `sdF<n>/ctl` (0644), `sdF<n>/data` (0640) and the named partitions, their lengths in bytes; `part` and `delpart` through a unit's `ctl`; the qid path packs four fields (the type, the partition, the unit and the controller letter `F`); `sdbio`'s arithmetic — a call is byte-addressed and clipped at 2 MiB and at the partition's last sector, a read at or past the end returns 0 and a write there is "i/o error".  The donor's quirks are kept and pinned, and its words are behind the device prefix.  There is no `raw` file: virtio-blk takes no SCSI commands.  `sdctl` and a unit's `ctl` open for writing to the host owner alone; the other mode bits are reported, as every local device reports them.

The module is `#![forbid(unsafe_code)]` and knows no device.  The arch side publishes `SdDriverOps` — how many units, a unit's capacity in sectors, a post that puts one request of at most 8 whole sectors on the ring, a take that copies a completed IN's bytes out of the slot page, and whether a FLUSH must follow every write on a unit — and calls `devsd::completed(unit, ok)` from its interrupt handler.  A unit carries one transfer at a time: a per-unit owner and waiter list under the rank-91 lock `BlkIrq`, with the done flag and the waiter's registration under the same lock the IRQ side takes, so no completion can be missed; a request once posted is waited for.  A chunk the request covers whole goes straight from or to the caller's buffer, a partial one through a bounce page (at most two a transfer), which is what makes an unaligned write a read-modify-write that never crosses the partition's last sector.  Two locks: `TABLE` (unranked) holds the tree and the driver ops and is never taken from interrupt context; `XFER` (`BlkIrq`) is the one the handler touches, and nothing under it allocates, calls a hook or reaches the driver — D-26 read as "allocate or free" (`port/tests/devsd_heap_rank.rs`).

**The arch side** — the only `unsafe` of the plan, in the two PCI drivers: x86_64 under `## x86_64` above, aarch64 under `## aarch64`.

**What it costs** (recorded, not optimized — `13-01-SUMMARY.md`): a read request 37–65 µs under KVM and 0.48–0.66 ms under TCG on x86_64; a write is one host flush.  One transfer at a time a unit and 4 KiB of bounce a request.

**Provenance:** written from scratch in safe Rust from the donor's semantics; the transport is r9's own `port/src/virtio.rs`, not the `virtio-drivers` crate (the D-01 above).  **Reversibility: moderate** — the arch side's `SdDriverOps` is the seam a queue depth, MSI-X or another HBA would extend.

### pager_bridge + the sealed-frame demand pager (Phase 6 plan 06-14, DIST-16)

`port/src/pager_bridge.rs` (safe Rust, `#[forbid(unsafe_code)]`) joins the verified `MeshLane::BulkPage` ciphertext path to the demand-fault path.  The transport's Stage 1 Header MAC and Stage 2 Payload MAC both run on receive; `stage_verified_bulk` then decrypts only the parameter block (`Rread.count` / `StreamParamBlock`) at ChaCha20 counter 0 and stages each 4 KiB data page as a `SealedPageTicket` in `ds/src/aead_pager.rs`'s `AeadBackingTable` — the wire ciphertext is never decrypted on RX.  `AeadBackingTable` is safe Rust over three `AtomicU64` ticket words: a fault claims the slot through `EMPTY -> SEALED -> DECRYPTING -> RESIDENT`, so two CPUs faulting on the same vpage run ChaCha20 exactly once (host pin `aead_pager_smp_rfstack_contended_fault_decrypts_once`; the guest's `RFMEM | RFSTACK` analogue).  A generation cutover calls `Session::rekey_step_with_drain`, which hands the retiring generation and its RX lane keys to the drain *before* zeroizing them; `devmnt::on_peer_rekey_marker` runs `drain_mount_generation`, and `materialize_retiring_generation` walks every still-sealed `(mount, generation)` slot, decrypting in place.  Pin 7 (`aead_pager_rekey_marker_drains_retiring_generation_frames`) stages 16 pages under generation 0, crosses a threshold-8 cutover to generation 1, and asserts all 16 pages survive byte-for-byte before the key scrub.

The architecture half is `{x86_64,aarch64}/src/aead_fault.rs`, the plan's only new unsafe: `commit_page` runs inside `fpu::with_simd`, writes the faulting 64-byte line cache-hot, streams the remaining 63 lines with non-temporal stores (`MOVNTDQ`+`SFENCE` on x86_64 behind a CPUID/AVX2 gate with an SSE2 fallback for `qemu64`; `STNP`+`DMB ISH` on aarch64), and scrubs `xmm0..5` / `ymm0..5` or `v0..v5` before the guard restores the user state.  An aarch64 executable page additionally runs `DC CVAU -> DSB ISH -> IC IVAU -> DSB ISH -> ISB`.  `fault.rs` on both architectures asks `pager_bridge::pager_for(pid, va)` first: a hit allocates the frame, calls the pager's `resolve`, installs the leaf (`Text` RO+exec, `Data` RW+NX) and records the mapping; a miss falls through to the existing image/zero/attached paths.  Every `dev_exec` boot runs `pager_bridge::selftest` on two real frames (stage, fault once, retire-drain once) and prints `mesh: bulkpage pager selftest ok`, which the two-VM gates assert.

The scope is exactly wire ciphertext: private/anonymous heap encryption, `PKEY`/`WRPKRU`, `RFCKEY` and shadow frames remain retired.  `ds/src/aead_pager.rs` has zero unsafe; `port/src/pager_bridge.rs` has zero unsafe; the new unsafe is confined to the two audited `aead_fault.rs` files (UNSAFE-AUDIT.md).
