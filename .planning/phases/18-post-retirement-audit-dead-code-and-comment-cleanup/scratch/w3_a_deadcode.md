# Dead Code & Retire Hitlist for W3_A (209 hits)

| File:Line | Match | Snippet |
|---|---|---|
| `aarch64/src/runtime.rs:11` | `TODO` | `// TODO` |
| `aarch64/src/vm.rs:30` | `bring-up` | `/// the secondary's bring-up CPU) would interleave the` |
| `aarch64/src/vm.rs:110` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/vm.rs:413` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/vm.rs:671` | `TODO` | `/// TODO Assuming some of these requests are dynamic, but should not fail,` |
| `aarch64/src/vm.rs:1287` | `TODO` | `// TODO this needs to be a real virtual address allocator...` |
| `aarch64/src/vm.rs:1419` | `TODO` | `// TODO this should just call invalidate_all_tlb_entries afterwards?` |
| `aarch64/src/vm.rs:1420` | `#[allow(unused_variables)]` | `#[allow(unused_variables)]` |
| `aarch64/src/vm.rs:1484` | `#[allow(unused_variables)]` | `#[allow(unused_variables)]` |
| `aarch64/src/vm.rs:1527` | `#[allow(unused_variables)]` | `#[allow(unused_variables)]` |
| `aarch64/src/vm.rs:1559` | `#[allow(unused_variables)]` | `#[allow(unused_variables)]` |
| `aarch64/src/vm.rs:1687` | `TODO` | `// TODO Need to invalidate the single cache entry (+ optionally the recursive entry)` |
| `aarch64/src/io.rs:4` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/io.rs:12` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/io.rs:32` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/io.rs:54` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/io.rs:65` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/io.rs:78` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/io.rs:88` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/io.rs:98` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/io.rs:108` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/proc.rs:2913` | `bring-up` | `/// secondary_main (CPU 1's bring-up tail ends here; sched_stack_top` |
| `aarch64/src/regblock.rs:29` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/regblock.rs:49` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/smp.rs:1` | `bring-up` | `//! AArch64 SMP bring-up (SMP-02, SMP-04, SMP-07; D-25): per-CPU state via` |
| `aarch64/src/smp.rs:47` | `bring-up` | `/// The most CPUs the aarch64 bring-up supports (D-23: never hard-code 2).` |
| `aarch64/src/smp.rs:64` | `bring-up` | `/// Set once this CPU has completed its bring-up.` |
| `aarch64/src/smp.rs:78` | `bring-up` | `/// their boot-stack top from the 05-22 bring-up tail).` |
| `aarch64/src/smp.rs:169` | `bring-up` | `/// CPU as it completes bring-up (init_bsp for CPU 0, secondary_start's` |
| `aarch64/src/smp.rs:195` | `bring-up` | `/// Mark a CPU online (init_bsp for CPU 0; the secondary bring-up tail for` |
| `aarch64/src/smp.rs:200` | `bring-up` | `// bring-up context (BSP at early boot; the secondary under PSCI's` |
| `aarch64/src/smp.rs:208` | `bring-up` | `/// BSP bring-up (SMP-02): set `TPIDR_EL1 = &PER_CPU[0]` and mark CPU 0` |
| `aarch64/src/registers.rs:166` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/registers.rs:245` | `#[allow(dead_code)]` | `#[allow(dead_code)] // the constructor family is exercised by cfg(test) tests; fault.rs constructs directly after its EC match` |
| `aarch64/src/kmem.rs:24` | `TODO` | `// keeps base 0 (the vminit TODO contemplates an unmapped page 0).` |
| `aarch64/src/kmem.rs:138` | `TODO` | `/// TODO: Remove this altogether, otherwise it'll get used when it shouldn't.` |
| `aarch64/src/swap_arch.rs:387` | `retired` | `/// Queue a retired 4 KiB frame (e.g., from 2 MiB promotion, MEM-24) into the` |
| `aarch64/src/main.rs:22` | `bring-up` | `// SMP bring-up (SMP-02, SMP-04, SMP-07): per-CPU state via TPIDR_EL1,` |
| `aarch64/src/main.rs:34` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/main.rs:40` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/main.rs:41` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/main.rs:44` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/main.rs:46` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/main.rs:50` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/main.rs:403` | `bring-up` | `// Virt interrupt bring-up: arm the GIC, the generic timer` |
| `aarch64/src/main.rs:642` | `bring-up` | `/// secondary's own release-store at the end of its bring-up tail).  The` |
| `aarch64/src/main.rs:646` | `bring-up` | `/// microsecond-scale bring-up; a miss means the started CPU wedged,` |
| `aarch64/src/main.rs:673` | `bring-up` | `/// is a bring-up bug and panics by name.` |
| `aarch64/src/main.rs:697` | `bring-up` | `/// The secondary-CPU bring-up tail (SMP-04, Plan 05-22): `l.S`'s` |
| `aarch64/src/main.rs:706` | `bring-up` | `// machinery; PSCI secondary bring-up is wired for virt this phase` |
| `aarch64/src/deviceutil.rs:8` | `TODO` | `/// TODO Maybe make this a macro and wrap the error reporting?` |
| `aarch64/src/deviceutil.rs:37` | `TODO` | `/// TODO Maybe make this a macro and wrap the error reporting?` |
| `aarch64/src/syscall.rs:73` | `retired` | `/// _WSTAT(26) — the donor's retired "old wstat" slot (the 9k systab` |
| `aarch64/src/syscall.rs:100` | `retired` | `/// callees) against numbers 44/45, with 26/27 the retired old slots` |
| `aarch64/src/syscall.rs:665` | `retired` | `/// (namec::open_chan).  The retired scaffolding routed paths by literal` |
| `aarch64/src/syscall.rs:1553` | `retired` | `/// The old devroot-only prefix walk is retired (resolution lives in` |
| `aarch64/src/syscall.rs:3293` | `retired` | `// outside the mask.  The three retired crypto flags (CORR-04) no longer` |
| `aarch64/src/trap.rs:116` | `bring-up` | `/// bring-up tail's abandoned frames above the seed point (park_context,` |
| `aarch64/src/trap.rs:464` | `retired` | `// this frame, so the interrupt must already be retired — an active` |
| `aarch64/src/trap.rs:662` | `shim` | `/// by trap.S's `resume_el0_notes_exec`: that shim has already moved SP` |
| `aarch64/src/pre_mmu/vminit.rs:42` | `TODO` | `// keeps base 0 (the TODO at init_vm below contemplates an unmapped page 0).` |
| `aarch64/src/pre_mmu/vminit.rs:214` | `TODO` | `// TODO leave the first page unmapped to catch null pointer dereferences in unsafe code` |
| `aarch64/src/pre_mmu/vminit.rs:463` | `TODO` | `/// TODO Assuming some of these requests are dynamic, but should not fail,` |
| `aarch64/src/platform/mod.rs:6` | `shim` | `// because raspi4b is a re-export shim over raspi3b — their only divergence` |
| `aarch64/src/platform/raspi3b/uartpl011.rs:18` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/platform/raspi3b/uartpl011.rs:27` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/platform/raspi3b/uartmini.rs:27` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/platform/raspi3b/uartmini.rs:144` | `TODO` | `// TODO Get the clock freq via the mailbox, and update if it changes.` |
| `aarch64/src/platform/raspi3b/mailbox.rs:49` | `TODO` | `// TODO Split this into multiple buffers to allow parallel requests.` |
| `aarch64/src/platform/raspi3b/mailbox.rs:86` | `FIXME` | `// FIXME: two infinite loops - could go awry` |
| `aarch64/src/platform/raspi3b/mailbox.rs:201` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/platform/raspi3b/mailbox.rs:226` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/platform/raspi3b/mailbox.rs:233` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/platform/raspi3b/mailbox.rs:250` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `aarch64/src/platform/raspi3b/mailbox.rs:330` | `FIXME` | `// FIXME: Treating this a `u64` gets us a memory address. Pointer fun ahead.` |
| `aarch64/src/platform/raspi4b/mod.rs:2` | `shim` | `// data in the config TOMLs — so this is a thin re-export shim over raspi3b.` |
| `aarch64/src/platform/virt/timer.rs:90` | `bring-up` | `/// per-CPU, so every CPU runs this in its own bring-up.  The kernel` |
| `aarch64/src/platform/virt/timer.rs:98` | `bring-up` | `/// the secondary's bring-up tail re-runs just the arm + enable: the DTB` |
| `aarch64/src/platform/virt/timer.rs:109` | `bring-up` | `/// bring-up's bounded online-wait measures with (the BSP spins there with` |
| `aarch64/src/platform/virt/timer.rs:158` | `bring-up` | `/// bring-up's prints after unmask_irq never kept.  It stays gated off` |
| `aarch64/src/platform/virt/pci.rs:2` | `bring-up` | `//! plus the virtio-net device bring-up and IRQ handler (07-06,` |
| `aarch64/src/platform/virt/pci.rs:568` | `bring-up` | `// virtio-net device bring-up (07-06, NETDRV-02's boot half) — BAR` |
| `aarch64/src/platform/virt/pci.rs:657` | `retired` | `/// retired frame out under the VIRTIO_NET guard and ingresses the copy` |
| `aarch64/src/platform/virt/pci.rs:782` | `bring-up` | `/// bound at bring-up; the slot's posted flag IS the page's in-use` |
| `aarch64/src/platform/virt/pci.rs:901` | `bring-up` | `/// One queue's bring-up (§4.1.5.1.3 order): select → read queue_size` |
| `aarch64/src/platform/virt/pci.rs:1398` | `retired` | `// retired frame to a stack buffer and return its page to the free` |
| `aarch64/src/platform/virt/pci.rs:1494` | `retired` | `// D-05 leg 1 (08-06): the devip seam's RX wake — the retired` |
| `aarch64/src/platform/virt/pci.rs:1505` | `retired` | `// Replenish RX (reposting the retired pages), then ONE notify —` |
| `aarch64/src/platform/virt/pci.rs:1713` | `bring-up` | `/// whole bring-up runs with interrupts masked, and its `gic::enable` —` |
| `aarch64/src/platform/virt/pci.rs:2991` | `bring-up` | `/// One console queue's bring-up: size as offered, three ring pages, one` |
| `aarch64/src/platform/virt/rtc.rs:111` | `#[allow(dead_code)]` | `#[allow(dead_code)] // registered as devcons's clock hook by exec_prologue (dev_exec)` |
| `aarch64/src/platform/virt/rtc.rs:120` | `#[allow(dead_code)]` | `#[allow(dead_code)] // registered as devcons's clock adjust hook by exec_prologue (dev_exec)` |
| `aarch64/src/platform/virt/rtc.rs:127` | `#[allow(dead_code)]` | `#[allow(dead_code)] // read by main's clock self-test (dev_exec)` |
| `aarch64/src/platform/virt/gic/gicv3.rs:9` | `bring-up` | `// via mrs/msr).  The bring-up sequence:` |
| `x86_64/src/runtime.rs:13` | `bring-up` | `// bring-up) — the panic message IS the boot's diagnosis, on the` |
| `x86_64/src/uart16550.rs:106` | `bring-up` | `/// back.  This is the bring-up console's RX path — the timer's tick` |
| `x86_64/src/uart16550.rs:142` | `retired` | `// retired.` |
| `x86_64/src/uart16550.rs:155` | `bring-up` | `// bring-up sweep and DISCARDED — the chain's interactive gate (the` |
| `x86_64/src/cpu.rs:12` | `bring-up` | `/// long-mode bring-up (leaving Star/Lstar/Sfmask at 0); the kernel-init` |
| `x86_64/src/cpu.rs:485` | `retired` | `/// Unused since the old-generation vsvm init retired (l.S's warp64 does` |
| `x86_64/src/cpu.rs:493` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/cpu.rs:498` | `retired` | `// memory.  (Unused since the old vsvm init retired; kept for the` |
| `x86_64/src/dat.rs:271` | `#[allow(unused)]` | `#[allow(unused)]` |
| `x86_64/src/dat.rs:273` | `#[allow(unused)]` | `#[allow(unused)] // XXX: remove soon.` |
| `x86_64/src/dat.rs:343` | `bring-up` | `/// the online flag the BSP polls during INIT-SIPI-SIPI bring-up, the` |
| `x86_64/src/dat.rs:385` | `bring-up` | `/// This CPU completed bring-up (the BSP polls it in start_aps; the` |
| `x86_64/src/dat.rs:544` | `bring-up` | `/// bring-up tail sets it (the handshake the BSP polls).` |
| `x86_64/src/dat.rs:585` | `bring-up` | `/// post-bring-up mutable fields are atomics or SyncUnsafeCell with` |
| `x86_64/src/dat.rs:653` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/dat.rs:662` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/proc.rs:3956` | `shim` | `/// shim hands it to trap_return, which iretq's into ring 3 and` |
| `x86_64/src/proc.rs:5694` | `shim` | `// first_entry trampoline — pc = the shim, sp = a kstack scratch` |
| `x86_64/src/proc.rs:5696` | `shim` | `// rbx = the planted Ureg (the shim's carrier into rdi).` |
| `x86_64/src/smp.rs:1` | `bring-up` | `//! x86_64 SMP bring-up (SMP-01, SMP-02, SMP-07; D-25): the` |
| `x86_64/src/smp.rs:51` | `bring-up` | `// The SIPI AP bring-up trampoline (SMP-01) — assembled into .rodata (it` |
| `x86_64/src/smp.rs:92` | `bring-up` | `/// The most CPUs this bring-up supports (D-23: never hard-code 2) — the` |
| `x86_64/src/smp.rs:105` | `bring-up` | `/// end of its bring-up ([`mark_cpu_online`]), after publishing its Mach` |
| `x86_64/src/smp.rs:167` | `bring-up` | `/// BSP's published TSC rate — the AP bring-up never re-calibrates.  They` |
| `x86_64/src/smp.rs:220` | `bring-up` | `// (a restart of its bring-up on a running CPU — not a no-op on every` |
| `x86_64/src/smp.rs:274` | `bring-up` | `/// the CPU's bring-up before the online flag publishes it).` |
| `x86_64/src/smp.rs:281` | `bring-up` | `/// bring-up tail).  Pre-registration callers (early boot) read the` |
| `x86_64/src/smp.rs:298` | `bring-up` | `/// Count this CPU online (05-12: `ap_main`'s bring-up tail; the BSP is` |
| `x86_64/src/entropy.rs:54` | `RETIRED` | `/// The host-pin source override RETIRED (18-06/CR-02): the probe pins` |
| `x86_64/src/fpu.rs:568` | `bring-up` | `/// BSP FP bring-up (MEM-18, D-20): select the FP save format from CPUID,` |
| `x86_64/src/fpu.rs:624` | `bring-up` | `/// AP FP bring-up (MEM-18, D-20): apply the BSP's published format to` |
| `x86_64/src/fpu.rs:631` | `bring-up` | `/// bring-up bug, and the arm would #GP mid-boot — loud by name instead.` |
| `x86_64/src/fpu.rs:639` | `bring-up` | `(heterogeneous CPU bring-up)"` |
| `x86_64/src/fpu.rs:647` | `bring-up` | `/// bring-up, via [`init_ap`]).  The register file itself needs no init:` |
| `x86_64/src/fpu.rs:654` | `bring-up` | `/// re-affirmed here by name, so the bring-up contract is explicit.` |
| `x86_64/src/allocator.rs:54` | `shim` | `/// could need it.  The rank order holds by construction: the shim` |
| `x86_64/src/swap_arch.rs:610` | `retired` | `/// Queue a freed 4 KiB frame (e.g., an old frame retired by 2 MiB promotion,` |
| `x86_64/src/main.rs:35` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/main.rs:37` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/main.rs:38` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/main.rs:41` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/main.rs:43` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/main.rs:45` | `bring-up` | `// SMP bring-up (SMP-01/02/07, 05-11/05-12): the MADT-driven` |
| `x86_64/src/main.rs:50` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/main.rs:52` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/main.rs:54` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/main.rs:56` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/main.rs:58` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/main.rs:172` | `retired` | `// Mach's descriptor addresses; retired with the old generation).` |
| `x86_64/src/main.rs:353` | `bring-up` | `// main9 window shape): the whole virtio-net bring-up — BAR` |
| `x86_64/src/main.rs:354` | `bring-up` | `// sizing/assignment, the modern-only negotiation, queue bring-up,` |
| `x86_64/src/main.rs:363` | `bring-up` | `// and the same discipline — each disk's whole bring-up runs with IRQs` |
| `x86_64/src/main.rs:575` | `bring-up` | `/// arming live.  l.S already sets Efer.Sce for long-mode bring-up (with` |
| `x86_64/src/main.rs:646` | `bring-up` | `/// never publishes online is a bring-up bug (start_one_ap names it).` |
| `x86_64/src/main.rs:684` | `bring-up` | `/// the bring-up; the scheduler loop's `idle_wait` (sti;hlt;cli) is the` |
| `x86_64/src/main.rs:734` | `bring-up` | `// 4. This CPU's FPU bring-up (MEM-18, D-20): apply the BSP's` |
| `x86_64/src/seg.rs:3` | `retired` | `//! Relocated verbatim from the retired old-generation `vsvm.rs` (13-02)` |
| `x86_64/src/seg.rs:234` | `retired` | `/// separate-page init_in fill is retired with it).` |
| `x86_64/src/syscall.rs:63` | `retired` | `/// _WSTAT(26) — the donor's retired "old wstat" slot (this tree's 9k` |
| `x86_64/src/syscall.rs:89` | `retired` | `/// callees) against numbers 44/45, with 26/27 the retired old slots` |
| `x86_64/src/syscall.rs:4045` | `retired` | `// outside the mask.  The three retired crypto flags (CORR-04) no longer` |
| `x86_64/src/sharedseg.rs:1144` | `retired` | `/// 6. Quarantine all retired 4 KiB frames and replaced PT pages; clear` |
| `x86_64/src/trap.rs:22` | `retired` | `// The retired SWAPGS witness-bit discipline (SWAPPED/SWAPPED_CS_OFFSET,` |
| `x86_64/src/trap.rs:28` | `Retired` | `// which carries only CPU-written selector bits).  Retired with the` |
| `x86_64/src/trap.rs:893` | `bring-up` | `// a wild pointer (14-06's chain bring-up needed exactly` |
| `x86_64/src/trap.rs:914` | `bring-up` | `// forever (observed live at 13-03 bring-up: a 6 MiB serial storm` |
| `x86_64/src/trap.rs:983` | `retired` | `/// interrupt must already be retired — an active LAPIC in-service line` |
| `x86_64/src/platform/q35/timer.rs:94` | `bring-up` | `/// start_one_ap paces the AP bring-up with it); `tick_rearm` reads` |
| `x86_64/src/platform/q35/timer.rs:145` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/platform/q35/timer.rs:158` | `#[allow(dead_code)]` | `#[allow(dead_code)] // read by the network stack's clock (the ip key)` |
| `x86_64/src/platform/q35/timer.rs:172` | `#[allow(dead_code)]` | `#[allow(dead_code)] // consumed by lapic::init_ap (05-12's ap_main)` |
| `x86_64/src/platform/q35/timer.rs:352` | `bring-up` | `// split re-keyed to the tick-polled 16550): the bring-up profile` |
| `x86_64/src/platform/q35/timer.rs:417` | `xxx` | `/// KVM and TCG legs' 2,496,10x,xxx..2,496,74x,xxx), so a real report` |
| `x86_64/src/platform/q35/timer.rs:452` | `bring-up` | `/// TSC-paced delay then collapsed: the AP bring-up's 10 ms wait after` |
| `x86_64/src/platform/q35/timer.rs:642` | `bring-up` | `// the AP bring-up's 10 ms INIT-to-SIPI wait at 2.4 GHz` |
| `x86_64/src/platform/q35/timer.rs:654` | `bring-up` | `/// PIT's cross-check rejects it; at the wrong rate the AP bring-up's` |
| `x86_64/src/platform/q35/lapic.rs:434` | `#[allow(dead_code)]` | `#[allow(dead_code)] // consumed by 05-12's ap_main` |
| `x86_64/src/platform/q35/mb2.rs:138` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/platform/q35/mb2.rs:204` | `#[allow(dead_code)]` | `#[allow(dead_code)] // dev_exec-only consumers (main's prologue); tests pin it` |
| `x86_64/src/platform/q35/mb2.rs:208` | `#[allow(dead_code)]` | `#[allow(dead_code)] // dev_exec-only consumers (main's prologue); tests pin it` |
| `x86_64/src/platform/q35/mb2.rs:331` | `#[allow(dead_code)]` | `#[allow(dead_code)] // dev_exec-only consumers (main's prologue); tests pin it` |
| `x86_64/src/platform/q35/mb2.rs:566` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/platform/q35/mb2.rs:573` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/platform/q35/mb2.rs:611` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `x86_64/src/platform/q35/pci.rs:987` | `bring-up` | `// with its audit print, the §4.1.5.1.3 queue bring-up, RX pre-post +` |
| `x86_64/src/platform/q35/pci.rs:1053` | `retired` | `/// handler copies each retired frame into this MTU-cap stack buffer` |
| `x86_64/src/platform/q35/pci.rs:1093` | `bring-up` | `/// bound at bring-up; the slot's posted flag IS the page's in-use` |
| `x86_64/src/platform/q35/pci.rs:1383` | `bring-up` | `/// pinned beside the bring-up.` |
| `x86_64/src/platform/q35/pci.rs:1389` | `bring-up` | `/// One queue's bring-up (§4.1.5.1.3 order): select → read queue_size` |
| `x86_64/src/platform/q35/pci.rs:1916` | `retired` | `// each retired frame to the stack buffer and return its page to the` |
| `x86_64/src/platform/q35/pci.rs:2018` | `retired` | `// Replenish RX (reposting the retired pages), then ONE notify —` |
| `x86_64/src/platform/q35/pci.rs:2219` | `bring-up` | `/// bring-up runs with interrupts masked, and its `ioapic::enable` — the` |
| `x86_64/src/platform/q35/pci.rs:2322` | `bring-up` | `/// bring-up.  Everything runs before the lock is taken — the five pages` |
| `x86_64/src/platform/q35/pci.rs:2671` | `retired` | `///   lost by reading one disk's byte before another's request is retired.` |
| `x86_64/src/platform/q35/pci.rs:2831` | `bring-up` | `/// under cfg(dev_gpu): the whole bring-up runs with interrupts masked,` |
| `x86_64/src/platform/q35/pci.rs:3032` | `bring-up` | `/// One console queue's bring-up: size as offered, three ring pages, one` |
| `x86_64/src/platform/q35/ioapic.rs:18` | `bring-up` | `// this driver uses the 0x10 layout, verified at bring-up against the` |
| `x86_64/src/platform/q35/ioapic.rs:60` | `#[allow(dead_code)]` | `#[allow(dead_code)] // enable() ORs it — the bind is its first caller the 13-05 dev_ether bind (idle q35 leaves it unlinked)` |
| `x86_64/src/platform/q35/ioapic.rs:87` | `#[allow(dead_code)]` | `#[allow(dead_code)] // read by override_applies — the bind's routing call (the 13-05 dev_ether bind)` |
| `x86_64/src/platform/q35/ioapic.rs:89` | `#[allow(dead_code)]` | `#[allow(dead_code)] // as overrides` |
| `x86_64/src/platform/q35/ioapic.rs:96` | `#[allow(dead_code)]` | `#[allow(dead_code)] // kernel callers arrive with the bind (the 13-05 dev_ether bind); tests pin it now` |
| `x86_64/src/platform/q35/ioapic.rs:109` | `#[allow(dead_code)]` | `#[allow(dead_code)] // kernel callers arrive with the bind (the 13-05 dev_ether bind); tests pin it now` |
| `x86_64/src/platform/q35/ioapic.rs:126` | `#[allow(dead_code)]` | `#[allow(dead_code)] // kernel callers arrive with the bind (the 13-05 dev_ether bind); tests pin it now` |
| `x86_64/src/platform/q35/ioapic.rs:182` | `#[allow(dead_code)]` | `#[allow(dead_code)] // reached through the module-level fold below (dev_exec's COM1 RX line)` |
| `x86_64/src/platform/q35/ioapic.rs:188` | `#[allow(dead_code)]` | `#[allow(dead_code)] // enable()'s table bounds (the 13-05 dev_ether bind)` |
| `x86_64/src/platform/q35/ioapic.rs:212` | `bring-up` | `// The bring-up cross-check print: ID + version + the table` |
| `x86_64/src/platform/q35/ioapic.rs:252` | `#[allow(dead_code)]` | `#[allow(dead_code)] // callers are the dev_ether/dev_sd binds and dev_exec's COM1 RX init (idle q35 leaves them unlinked)` |
| `x86_64/src/platform/q35/ioapic.rs:277` | `#[allow(dead_code)]` | `#[allow(dead_code)] // enable()'s publish-once reader (the 13-05 dev_ether bind)` |
| `x86_64/src/platform/q35/mod.rs:4` | `bring-up` | `// MCFG-driven PCI/ECAM discovery; the later bring-up layers (ioapic,` |
| `x86_64/src/platform/q35/mod.rs:33` | `bring-up` | `/// The walked ACPI facts, published once for the later bring-up layers` |
| `x86_64/src/platform/q35/acpi.rs:168` | `bring-up` | `/// (SMP-01 — the INIT-SIPI-SIPI bring-up's target list).` |
| `x86_64/src/platform/q35/acpi.rs:1262` | `bring-up` | `assert_eq!(madt.ncpus, 2, "online-capable counts as a bring-up candidate");` |
| `x86_64/src/platform/q35/rtc.rs:271` | `#[allow(dead_code)]` | `#[allow(dead_code)] // registered as devcons's clock hook by exec_prologue (dev_exec)` |
| `x86_64/src/platform/q35/rtc.rs:282` | `#[allow(dead_code)]` | `#[allow(dead_code)] // registered as devcons's clock adjust hook by exec_prologue (dev_exec)` |
| `x86_64/src/platform/q35/netgate.rs:349` | `retired` | `// golden: N replies retired, drained, one interrupt per` |
