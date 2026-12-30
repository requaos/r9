#![allow(clippy::upper_case_acronyms)]
#![allow(internal_features)]
#![cfg_attr(not(any(test)), no_std)]
#![cfg_attr(not(test), no_main)]
#![feature(alloc_error_handler)]
#![feature(core_intrinsics)]
#![feature(sync_unsafe_cell)]
#![forbid(unsafe_op_in_unsafe_fn)]

mod allocator;
mod boot_time;
mod cache;
mod debugflags;
mod deviceutil;
mod io;
mod kmem;
mod kstack;
mod maplog;
mod pagealloc;
mod sharedseg;
mod param;
mod platform;
mod pre_mmu;
// TPIDR_EL1 per-CPU state, PSCI startup of DTB secondaries and GIC SGIs.
mod smp;
// Non-exec profiles compile the loader without calling exec_bootstrap.
#[allow(dead_code)]
mod exec;
mod fault;
mod aead_fault;
mod fpu;
#[allow(dead_code)]
mod proc;
#[allow(dead_code)]
mod proc_mig;
mod regblock;
mod registers;
#[allow(dead_code)]
mod swap_arch;
mod swtch;
mod syscall;
mod textcopy;
mod trap;
mod usermem;
mod vm;
mod vmdebug;
#[cfg(dev_vm)]
mod vmm;

extern crate alloc;

use alloc::boxed::Box;
use core::sync::atomic::Ordering;
use param::KZERO;
use port::mem::{PhysAddr, PhysRange, VirtRange};
use port::println;
use vm::{Entry, RootPageTableType, VaMapping};

use crate::kmem::{
    boottext_physrange, bss_physrange, data_physrange, rodata_physrange, text_physrange,
    total_kernel_physrange,
};
use crate::vm::PageSize;

#[cfg(not(test))]
core::arch::global_asm!(include_str!("l.S"));

fn print_memory_range(name: &str, range: &PhysRange) {
    let size = range.size();
    println!("  {name}{range} ({size:#x})");
}

fn print_binary_sections() {
    println!("Binary sections:");
    print_memory_range("boottext:\t", &boottext_physrange());
    print_memory_range("text:\t\t", &text_physrange());
    print_memory_range("rodata:\t", &rodata_physrange());
    print_memory_range("data:\t\t", &data_physrange());
    print_memory_range("bss:\t\t", &bss_physrange());
    print_memory_range("total:\t", &total_kernel_physrange());
}

fn print_memory_info() {
    println!("Memory usage:");
    let (used, total) = pagealloc::usage_bytes();
    println!("  Used:\t\t{used:#016x}");
    println!("  Total:\t{total:#016x}");
}

// https://github.com/raspberrypi/documentation/blob/develop/documentation/asciidoc/computers/raspberry-pi/revision-codes.adoc
#[cfg(not(platform = "virt"))]
fn print_pi_name(board_revision: u32) {
    let name = match board_revision {
        0xa21041 => "Raspberry Pi 2B",
        0xa02082 => "Raspberry Pi 3B",
        0xb03114 | 0xb03115 => "Raspberry Pi 4B",
        0xc03111..=0xc03115 => "Raspberry Pi 4B",
        0xd03114 | 0xd03115 => "Raspberry Pi 4B (8 GB)",
        0xa220a0 => "Raspberry Compute Module 3",
        _ => "Unrecognised",
    };
    println!("  Board Name:\t{name}");
}

#[cfg(not(platform = "virt"))]
fn print_board_info() {
    println!("Board information:");
    let board_revision = platform::mailbox::get_board_revision();
    print_pi_name(board_revision);
    println!("  Board Rev:\t{board_revision:#010x}");
    let model = platform::mailbox::get_board_model();
    println!("  Board Model:\t{model:#010x}");
    let serial = platform::mailbox::get_board_serial();
    println!("  Serial Num:\t{serial:#010x}");
    let platform::mailbox::MacAddress { a, b, c, d, e, f } = platform::mailbox::get_board_macaddr();
    println!("  MAC Address:\t{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}");
    let fw_revision = platform::mailbox::get_firmware_revision();
    println!("  Firmware Rev:\t{fw_revision:#010x}");
}

fn print_stacks() {
    unsafe extern "C" {
        static interruptstackbase: [u64; 0];
        static interruptstacksz: [u64; 0];
    }

    // SAFETY: trap.S reserves the interrupt stack and defines
    // interruptstacksz as an absolute (.equ) symbol — its "address" IS the
    // size value; only the zero-sized markers' addresses are read (the
    // link-sym class), never their contents.
    let interrupt_stack_base = unsafe { interruptstackbase.as_ptr().addr() };
    // SAFETY: as above — interruptstacksz's address IS the size value.
    let interrupt_stack_max = interrupt_stack_base + unsafe { interruptstacksz.as_ptr().addr() };
    let range = VirtRange(interrupt_stack_base..interrupt_stack_max);
    let range_size = range.size();
    println!("Interrupt stack:\t {range} ({range_size:#x})");
}

/// dtb_va is the virtual address of the DTB structure.  The physical address is
/// assumed to be dtb_va-KZERO.
#[unsafe(no_mangle)]
pub extern "C" fn main9(dtb_va: usize) {
    #[cfg(platform = "raspi4b")]
    {
        platform::devcons::init_early();
        println!("raspi4b: main9 dtb_va={dtb_va:#x}");
    }
    #[cfg(platform = "orangepi5pro")]
    {
        crate::pre_mmu::util::install_early_console();
        crate::pre_mmu::util::putstr_post_mmu("main9: enter\n");
    }
    // Set TPIDR_EL1 = &PER_CPU[0] BEFORE trap::init installs
    // VBAR_EL1 — any trap that fires after the vectors are armed reads
    // cur_frame through TPIDR_EL1 (offset 0 of PerCpu).  Also publish
    // the BSP's MMU state (MAIR/TCR/TTBR0/TTBR1) for secondary CPUs
    // before any CPU_ON.
    smp::init_bsp();
    smp::publish_boot_state();
    // Register the aarch64 SmpArch hooks with port::smp
    // BEFORE any trap can fire — from this point the IrqSpinLock IRQ
    // mask/restore, the lock-rank assertions and the watchdog run on the
    // real per-CPU hooks (the safe single-CPU defaults until now).
    smp::register_port_smp();
    trap::init();
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("main9: trap\n");
    // This CPU's cur_kstack (the PerCpu trap-entry-stack slot) starts at
    // the legacy interrupt stack so pre-process traps behave exactly as
    // before; the first proc's activation repoints it.  Before any IRQ
    // can unmask.
    proc::init_trap_stacks();
    // The kernel-stack windows: one span of kernel addresses per table
    // slot, reserved before the first process is built into one (kstack.rs).
    kstack::init();
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("main9: kstack\n");
    // Raspi has no interrupt handlers to arm, so unmask at the point the
    // combined trap::init always unmasked.  Virt deliberately does NOT unmask
    // here — it calls unmask_irq() after GIC + timer + UART RX are armed.
    #[cfg(not(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro")))]
    trap::unmask_irq();

    // Virt ELF boot: qemu 11.1.2 passes x0 = 0 and loads no DTB for ELF
    // kernels.  init_vm (pre-MMU) already substituted
    // the fixed PA 0x40000000 and mapped the DTB at KZERO + 0x40000000; this
    // is the VA-side twin of that fallback.  Raspi delivers x0 via the boot
    // stub, so a null there is a genuine error, not this contract.
    #[cfg(platform = "virt")]
    let dtb_va = if dtb_va - KZERO == 0 { KZERO + 0x4000_0000 } else { dtb_va };

    // Record the DTB's VA for the D-17 random device's lazy rng-seed
    // parse (08-06 — the parse runs at the first /dev/random read, off
    // this recorded address; the DTB is reserved in pagealloc below and
    // its KZERO+PA mapping is never torn down).
    #[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
    platform::devcons::set_dtb_va(dtb_va);

    // Parse the DTB before we set up memory so we can correctly map it.
    // The two-pass construction: header prefix learns totalsize, then the
    // full slice.
    // SAFETY: dtb_va names the DTB mapped at KZERO+PA by vminit (the
    // pre-MMU mapping is still live — main9 runs before any teardown);
    // valid and readable for the parse.  The header prefix sits inside the
    // first mapped page; the full totalsize range is inside the mapping.
    let dt = unsafe {
        let prefix = core::slice::from_raw_parts(dtb_va as *const u8, port::fdt::FDT_HEADER_SIZE);
        let total = port::fdt::DeviceTree::header_totalsize(prefix).unwrap();
        port::fdt::DeviceTree::new(core::slice::from_raw_parts(dtb_va as *const u8, total))
            .unwrap()
    };
    let dtb_physrange = PhysRange::with_pa_len(PhysAddr::new((dtb_va - KZERO) as u64), dt.size());
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("main9: dtb\n");
    boot_time::arm_from_dt(&dt);

    // Initrd discovery: the host places the image in
    // guest RAM via qemu's generic loader at a fixed PA — qemu's -initrd
    // never delivers for ELF kernels (hw/arm/boot.c) — and xtask's patched
    // DTB carries linux,initrd-start/end (u64 BE cells) in /chosen.  Absent
    // /chosen or absent props is fine (config_virt.toml carries no initrd);
    // present-but-malformed is a host harness bug, so fail loudly.
    // The console UART is not registered until devcons::init below, so the
    // marker print is deferred to after that; the invalid-range panic path
    // uses the early-uart putstr so it can never be swallowed.
    let initrd = match dt.find_by_path("/chosen") {
        Some(chosen) => {
            let start = dt.property(&chosen, "linux,initrd-start").and_then(|p| {
                dt.property_value_as_u64(&p)
                    .or_else(|| dt.property_value_as_u32(&p).map(u64::from))
            });
            let end = dt.property(&chosen, "linux,initrd-end").and_then(|p| {
                dt.property_value_as_u64(&p)
                    .or_else(|| dt.property_value_as_u32(&p).map(u64::from))
            });
            match (start, end) {
                (Some(start), Some(end)) => {
                    // Validate against all DTB memory banks so boards whose RAM
                    // starts below 0x4000_0000 (e.g. raspi4b at 0x0, opi5pro at
                    // 0x20_0000) accept firmware-placed initrds cleanly.
                    let in_ram = dt
                        .find_device_type("memory")
                        .flat_map(|m| {
                            dt.property_translated_reg_iter(m).flat_map(|r| r.regblock())
                        })
                        .map(|r| PhysRange::from(&r))
                        .any(|r| start >= r.start().addr() && end <= r.end().addr());
                    if start >= end || !in_ram {
                        panic!("initrd: invalid range start={start:#x} end={end:#x}");
                    }
                    let size = end - start;
                    // Reserve the initrd pages alongside
                    // dtb_physrange so pagealloc never hands the image bytes
                    // out later.
                    let physrange =
                        PhysRange::with_pa_len(PhysAddr::new(start), size as usize)
                            .round(PageSize::Page4K.size());
                    Some((start, end, size, physrange))
                }
                _ => None,
            }
        }
        None => None,
    };
    let initrd_physrange = initrd.as_ref().map(|(_, _, _, r)| r.clone());
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("main9: initrd\n");

    // Reserve 0..0x80000 on raspi4b so pagealloc never zeroes armstub8 or the
    // secondary-core spin-table (0xd8..0xf8).
    #[cfg(platform = "raspi4b")]
    let low_stub_physrange = Some(PhysRange::with_end(0, 0x0008_0000));
    #[cfg(not(platform = "raspi4b"))]
    let low_stub_physrange: Option<PhysRange> = None;

    // Set up page allocator
    let mut physranges = [
        low_stub_physrange,
        Some(dtb_physrange.round(PageSize::Page4K.size())),
        Some(boottext_physrange().add(&text_physrange())),
        Some(rodata_physrange()),
        Some(data_physrange().add(&bss_physrange())),
        initrd_physrange,
    ];
    physranges.sort_by_key(|a| a.as_ref().map(|r| r.start()));
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("main9: pagealloc\n");
    if let Err(err) = pagealloc::init_page_allocator(&dt, physranges.into_iter().flatten()) {
        panic!("error:Couldn't mark unused pages as free: err: {:?}", err);
    }
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("main9: pagealloc ok\n");
    #[cfg(not(test))]
    allocator::heap_grows_from_the_page_allocator();
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("main9: heap\n");

    platform::devcons::init(&dt);
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("main9: devcons\n");
    boot_time::mark("kernel-console");
    println!();
    println!("r9 from the Internet");
    println!("DTB found at: {:#x}", dtb_va);
    println!("midr_el1: {:?}", registers::MidrEl1::read());
    boot_time::mark("kernel-banner");

    #[cfg(not(platform = "virt"))]
    platform::mailbox::init(&dt);
    #[cfg(platform = "raspi4b")]
    platform::mailbox::set_clock_rate(3, 1_500_000_000, 0);

    // The console is live now: emit the probe marker + the paqfs
    // proof, AFTER the banner (banner-first emission order).  The mapped
    // image slice is kept for the dev_exec orchestration (devroot's
    // mount source).
    let initrd_img: Option<&'static [u8]> = match initrd {
        Some((start, end, size, physrange)) => {
            println!("initrd: start={start:#x} end={end:#x} size={size}");

            // Prove the delivery chain end-to-end with real
            // bytes.  Map the (page-rounded) initrd PA range into the kernel
            // table at KZERO+PA — the same VaMapping::Offset(KZERO)
            // convention vminit uses for the DTB — then parse the bytes as
            // paqfs and print one `paqfs: <name>` line per root entry.
            // pagealloc reserved the range above, so the image bytes
            // are intact; map_phys_range allocates only table pages.
            let mut physpage_allocator = vm::PhysPageAllocator {};
            let mut vmtrait_impl = vm::VmTraitImpl {};
            if let Err(err) = vm::kernel_pagetable().map_phys_range(
                &mut physpage_allocator,
                &mut vmtrait_impl,
                "initrd",
                &physrange,
                vm::VaMapping::Offset(KZERO),
                vm::Entry::rw_kernel_data(),
                vm::PageSize::Page4K,
                vm::RootPageTableType::Kernel,
            ) {
                panic!("initrd: map failed: {err:?}");
            }
            // SAFETY: the initrd's KZERO+PA range was just mapped r/o in
            // the kernel table above and reserved in pagealloc at boot
            // — the bytes are the live image for the kernel's
            // lifetime (devroot's mount source).
            let img = unsafe {
                core::slice::from_raw_parts((KZERO + start as usize) as *const u8, size as usize)
            };
            // With an initrd configured, an unreadable image is a
            // build/harness bug — fail loudly.
            match port::paqfs::Paqfs::open_image(img) {
                Ok(fs) => match fs.root_dir().and_then(|root| fs.read_dir(&root)) {
                    Ok(entries) => {
                        for entry in &entries {
                            println!(
                                "paqfs: {}",
                                core::str::from_utf8(&entry.name).unwrap_or("<bad-utf8>")
                            );
                        }
                    }
                    Err(err) => {
                        println!("paqfs: open failed: {err}");
                        panic!("paqfs: root walk failed: {err}");
                    }
                },
                Err(err) => {
                    println!("paqfs: open failed: {err}");
                    panic!("paqfs: {err}");
                }
            }
            Some(img)
        }
        None => {
            println!("initrd: none");
            None
        }
    };
    // Consumed only by the dev_exec exec orchestration below.
    #[cfg(not(dev_exec))]
    let _ = initrd_img;
    boot_time::mark("kernel-initrd");

    print_stacks();

    print_binary_sections();

    #[cfg(not(platform = "virt"))]
    print_board_info();
    // The virt "what machine am I on" slot: DTB-derived machine info
    // instead of the mailbox-driven board info.
    #[cfg(platform = "virt")]
    platform::print_machine_info(&dt);
    print_memory_info();

    // vmdebug::print_recursive_tables(RootPageTableType::Kernel);
    // vmdebug::print_recursive_tables(RootPageTableType::User);

    {
        let mut page_table = vm::kernel_pagetable();
        let entry = Entry::rw_kernel_data();
        for i in 0..3 {
            let alloc_result = pagealloc::allocate_virtpage(
                &mut page_table,
                "testkernel",
                entry,
                VaMapping::Offset(KZERO),
                RootPageTableType::Kernel,
            );
            match alloc_result {
                Ok(_allocated_page) => {}
                Err(err) => {
                    println!("Error allocating page in kernel space ({i}): {:?}", err);
                    break;
                }
            }
        }
    }

    // vmdebug::print_recursive_tables(RootPageTableType::Kernel);
    // vmdebug::print_recursive_tables(RootPageTableType::User);

    let _b = Box::new("ddododo");

    println!("looping now");

    // Virt interrupt bring-up: arm the GIC, the generic timer
    // and the UART RX path, and only then unmask IRQs.  Any earlier unmask
    // would hit trap()'s sync-path wedge with no handler armed.
    #[cfg(platform = "virt")]
    {
        platform::gic::init(&dt);
        // CNTP generic timer: PPI 14 -> INTID 16+14 (SPIs need ITARGETSR,
        // PPIs don't -- enable() applies that rule itself).
        platform::gic::enable(30, 0xA0);
        // SGI 0 (resched) + SGI 1 (TLB shootdown) on the BSP's OWN GIC
        // bank/frame: secondaries enable theirs in
        // gic::init_secondary_cpu; the BSP's land here so an IPI aimed at
        // CPU 0 (a wake off CPU 1's run-queue enqueue, a CPU-1-initiated
        // shootdown) is delivered rather than dropped at the interface.
        platform::gic::enable(smp::SGI_RESCHED as u32, 0xA0);
        platform::gic::enable(smp::SGI_SHOOTDOWN as u32, 0xA0);
        platform::timer::init(&dt);
        // Use the generic counter to bound interrupt-context console lock waits.
        port::console::set_clock(&CONSOLE_CLOCK);
        // PL011 RX: SPI 1 -> INTID 32+1 -- an SPI, so enable() writes its
        // ITARGETSR cpu0 target.  Arm the UART's RXIM|RTIM path first.
        platform::pl011::init_rx();
        platform::gic::enable(33, 0xA0);

        // devether (dev_ether configs; D-10: the NIC is part of the
        // standard boot): bind the virtio-net NIC — pci probe → BAR/caps →
        // negotiate → queues → RX pre-post → publish → GIC arm → bind
        // print.  Inside the arming window (IRQs still masked) and ahead
        // of the dev_panic brk site, so the ring setup races nothing and
        // the panic profile's dump stays deterministic.  A missing NIC or
        // a rejected negotiation prints a loud named line and the boot
        // CONTINUES (kernel tolerant, gates strict).
        #[cfg(dev_ether)]
        platform::pci::bind_virtio_net(&dt);

        // The disks' bind (cfg(dev_sd)): the same
        // window, after the NIC's — each disk's BAR, queue and interrupt
        // armed before the unmask below.  A disk that fails is a loud line
        // and no unit; a machine without a disk binds none and says so.
        #[cfg(dev_sd)]
        platform::pci::bind_virtio_blk(&dt);

        // The GPU bind (cfg(dev_gpu)): the same
        // pre-unmask window; the controlq asks for no interrupt, so no
        // GIC line is armed.
        #[cfg(dev_gpu)]
        platform::pci::bind_virtio_gpu(&dt);
        #[cfg(dev_gpu)]
        match port::devgpu::boot_check() {
            Ok(()) => port::println!("gpu: boot check PASS"),
            Err(msg) => port::println!("gpu: boot check FAIL: {msg}"),
        }
        #[cfg(dev_gpu)]
        boot_time::mark("kernel-gpu");

        // The VirtIO-Sound bind (cfg(dev_audio)): four polled queues in
        // the same pre-unmask window; `#A/audiostat` is the gate's proof.
        #[cfg(dev_gpu)]
        platform::pci::bind_virtio_input(&dt);

        #[cfg(dev_audio)]
        platform::pci::bind_virtio_sound(&dt);
        #[cfg(dev_audio)]
        match port::devaudio::boot_check() {
            Ok(()) => port::println!("audio: boot check PASS"),
            Err(msg) => port::println!("audio: boot check FAIL: {msg}"),
        }

        // The VirtIO-console bind (cfg(dev_vport)): the
        // multiport control queues and per-port data queues; the gate's
        // #P/cc probe follows, still pre-unmask (the queues poll).
        #[cfg(dev_vport)]
        platform::pci::bind_virtio_console(&dt);
        #[cfg(dev_vport)]
        match port::devvirtioport::cc_boot_check("aarch64", 2) {
            Ok(()) => port::println!("cc: boot check PASS"),
            Err(msg) => port::println!("cc: boot check FAIL: {msg}"),
        }

        // The hypervisor backend (cfg(dev_vm)): CurrentEL/EL2 capability
        // probe and the safe `#V` scaffolding, then the gate's clone proof.
        #[cfg(dev_vm)]
        crate::vmm::probe_and_publish();
        #[cfg(dev_vm)]
        match port::devvm::boot_check() {
            Ok(()) => port::println!("vm: boot check PASS"),
            Err(msg) => port::println!("vm: boot check FAIL: {msg}"),
        }
        boot_time::mark("kernel-board-init");

        // Deliberate panic (dev_panic configs, e.g. --config virtpanic;
        // the hook itself is platform-agnostic): raise a sync exception
        // through the REAL trap path BEFORE IRQs unmask, so the panic log is
        // deterministic -- zero IRQ interleaving.  trap()'s sync branch dumps
        // the full TrapFrame, prints the "kernel halted" clean-halt marker,
        // and parks in wfi.
        #[cfg(dev_panic)]
        {
            println!("virtpanic: deliberate sync exception via brk #0 (D-12 debug config)");
            // The consolidated trap-interface primitive.
            trap::debug_sync_trap();
        }

        // Non-exec profiles enable IRQs before the idle loop. Exec profiles keep the
        // bootstrap non-preemptible until the seeded frame returns to EL0.
        //
        // 20-09 (dev_churn without the boot chain, the x86_64 17-02
        // shape): the churn profile's bootstrap replaces the first EL0
        // proc with the kernel-context churn driver (same prologue;
        // churngate's own walk/dispatch).  A dev_churn BOOT-CHAIN config
        // would keep the normal exec_bootstrap — its churn surface is the
        // per-exit heap marker, not the driver.
        #[cfg(not(dev_exec))]
        trap::unmask_irq();
        //
        // The DTB boot string (ARM-10) is read here, while the
        // DeviceTree is still in scope and after devcons::init, so an
        // over-long string's named panic reaches the console; it rides
        // into exec_bootstrap by value (which never returns, so the
        // buffer outlives the pairs borrowed from it).
        // The rfork text-copy I-cache guard (WINDOWS #49's residual):
        // before any process exists, prove a page rewritten through the
        // fork copy path executes its NEW code at the same VA.  A failure
        // halts the boot by name — every gate that boots an exec profile
        // runs it; the control count says whether this venue can see the
        // hazard at all (HVF: yes; TCG has no I-cache model).
        // not(test): selftest is kernel-only (textcopy.rs gates it the
        // same way), so the virtshell-cfg host tests compile this body
        // without it.
        #[cfg(all(not(test), dev_exec, any(not(dev_churn), dev_bootchain)))]
        {
            let (fresh, stale, rounds) = textcopy::selftest();
            println!(
                "icache: rfork text-copy selftest {fresh}/{rounds} fresh (control without maintenance: {stale}/{rounds} stale)"
            );
            if fresh != rounds {
                panic!(
                    "icache: rfork text-copy selftest FAILED, {fresh}/{rounds} fresh — a fork child would run stale instructions (WINDOWS #49)"
                );
            }
        }
        // The kernel-SIMD guard: before any process exists, prove a user
        // FP/SIMD state survives a kernel SIMD section (parked at begin,
        // restored at end) and that the example routine computes right.
        // A failure halts the boot by name, so every exec-profile gate
        // runs it.
        #[cfg(dev_exec)]
        match fpu::selftest() {
            Ok(sum) => println!(
                "fpu: kernel-SIMD selftest ok (user state parked and restored across the section; xor_fold16 {sum:#034x})"
            ),
            Err(why) => panic!("fpu: kernel-SIMD selftest FAILED: {why}"),
        }
        // DIST-16: the sealed-frame demand pager on two real kernel frames —
        // stage two sealed BulkPage pages, fault one (ChaCha20 counter
        // 1 + 64i, hot line + non-temporal stream, NEON scrub), then drain
        // the other under its retiring generation.  Exec profiles only, as
        // on x86_64: a non-exec boot unmasks IRQs just above, and the
        // commit's kernel SIMD section must not run interruptible.
        #[cfg(dev_exec)]
        {
            let c0 = crate::pagealloc::allocate_physpage()
                .expect("bulkpage: no frame for the pager self-test");
            let c1 = crate::pagealloc::allocate_physpage()
                .expect("bulkpage: no frame for the pager self-test");
            let plain = crate::pagealloc::allocate_physpage()
                .expect("bulkpage: no frame for the pager self-test");
            let pfn =
                |pa: port::mem::PhysAddr| (pa.addr() / port::mem::PAGE_SIZE_4K as u64) as u32;
            match port::pager_bridge::selftest(
                &crate::aead_fault::KernelFrames,
                [pfn(c0), pfn(c1)],
                pfn(plain),
            ) {
                Ok((faults, drained)) => println!(
                    "mesh: bulkpage pager selftest ok faults={faults} drained={drained}"
                ),
                Err(why) => panic!("mesh: bulkpage pager selftest FAILED: {why}"),
            }
            let _ = crate::pagealloc::deallocate_physpage(c0);
            let _ = crate::pagealloc::deallocate_physpage(c1);
            let _ = crate::pagealloc::deallocate_physpage(plain);
        }
        // Register the kernel-SIMD bracket, enable the ARMv8 NEON
        // path (mandatory on ARMv8), and prove the scalar and NEON set
        // kernels agree word-for-word and cardinality-for-cardinality
        // before any process exists.  A failure halts the boot by name.
        #[cfg(dev_exec)]
        {
            port::setops::register_simd_guard(|f| fpu::with_simd(|_| f()));
            port::setops::enable_simd(true);
            if !port::setops::selftest_simd_matches_scalar() {
                panic!("setops: NEON kernel disagrees with the scalar reference (MEM-17)");
            }
            println!("setops: simd=neon selftest=ok");
        }
        // SMP-13/D-28: start the in-kernel 9P2000.aead loopback server only
        // when the DTB /chosen/bootargs carry the exact `aeadloop=1` token.
        // The read sits inside this dev_exec block on purpose: platform::bootconf
        // is cfg(any(test, dev_exec)), so non-dev_exec virt configs never
        // reference it.  A default boot allocates nothing and exposes no #M.
        #[cfg(all(dev_exec, any(not(dev_churn), dev_bootchain)))]
        {
            let bootargs = platform::bootconf::read_bootargs(&dt);
            debugflags::arm(bootargs.as_bytes());
            if debugflags::vm_dump() {
                vmdebug::print_recursive_tables(RootPageTableType::Kernel);
            }
            if port::aead_loop::maybe_start_from_cmdline(
                core::str::from_utf8(bootargs.as_bytes()).unwrap_or(""),
            ) {
                println!("aeadloop: active device=#M dialect=9P2000.aead");
            }
            exec_bootstrap(&dt, initrd_img, bootargs);
        }
        #[cfg(all(dev_exec, dev_churn, not(dev_bootchain)))]
        platform::virt::churngate::bootstrap_and_run(&dt, initrd_img);
        #[cfg(not(dev_exec))]
        {
            // SMP-04/SMP-07: the arming window's publish-once cells are
            // all live (GIC + SGI banks, timer, PL011 RX, virtio-net) —
            // start the DTB-declared secondaries and prove the SGI 1
            // shootdown path, then park.
            start_secondaries_and_self_check(&dt);
            // The consolidated halt primitive (wfi wakes on each
            // tick; trap()'s IRQ branch erets back here).
            trap::park_forever()
        }
    }

    #[cfg(all(not(platform = "virt"), not(platform = "raspi4b"), not(platform = "orangepi5pro")))]
    {
        #[allow(clippy::empty_loop)]
        loop {}
    }

    #[cfg(any(platform = "raspi4b", platform = "orangepi5pro"))]
    {
        platform::gic::init(&dt);
        platform::gic::enable(platform::timer::CNTP_INTID, 0xA0);
        platform::gic::enable(smp::SGI_RESCHED as u32, 0xA0);
        platform::gic::enable(smp::SGI_SHOOTDOWN as u32, 0xA0);
        platform::timer::init(&dt);
        port::console::set_clock(&CONSOLE_CLOCK);
        platform::pl011::init_rx();
        platform::gic::enable(platform::pl011::AUX_UART_INTID, 0xA0);
        platform::board::init_devices(&dt);
        boot_time::mark("kernel-board-init");
        boot_time::mark("kernel-gpu");
        #[cfg(all(platform = "raspi4b", any(test, feature = "drv-bcm2711-v3d")))]
        if platform::v3d::ready() {
            boot_time::mark("kernel-v3d-ready");
        }

        #[cfg(not(dev_exec))]
        {
            trap::unmask_irq();
            start_secondaries_and_self_check(&dt);
            trap::park_forever()
        }

        #[cfg(all(not(test), dev_exec, any(not(dev_churn), dev_bootchain)))]
        {
            let (fresh, stale, rounds) = textcopy::selftest();
            println!(
                "icache: rfork text-copy selftest {fresh}/{rounds} fresh (control without maintenance: {stale}/{rounds} stale)"
            );
            if fresh != rounds {
                panic!(
                    "icache: rfork text-copy selftest FAILED, {fresh}/{rounds} fresh — a fork child would run stale instructions (WINDOWS #49)"
                );
            }
        }
        #[cfg(dev_exec)]
        match fpu::selftest() {
            Ok(sum) => println!(
                "fpu: kernel-SIMD selftest ok (user state parked and restored across the section; xor_fold16 {sum:#034x})"
            ),
            Err(why) => panic!("fpu: kernel-SIMD selftest FAILED: {why}"),
        }
        #[cfg(dev_exec)]
        {
            port::setops::register_simd_guard(|f| fpu::with_simd(|_| f()));
            port::setops::enable_simd(true);
            if !port::setops::selftest_simd_matches_scalar() {
                panic!("setops: NEON kernel disagrees with the scalar reference (MEM-17)");
            }
            println!("setops: simd=neon selftest=ok");
        }
        #[cfg(all(dev_exec, any(not(dev_churn), dev_bootchain)))]
        {
            let bootargs = platform::bootconf::read_bootargs(&dt);
            debugflags::arm(bootargs.as_bytes());
            if debugflags::vm_dump() {
                vmdebug::print_recursive_tables(RootPageTableType::Kernel);
            }
            if port::aead_loop::maybe_start_from_cmdline(
                core::str::from_utf8(bootargs.as_bytes()).unwrap_or(""),
            ) {
                println!("aeadloop: active device=#M dialect=9P2000.aead");
            }
            exec_bootstrap(&dt, initrd_img, bootargs);
        }
    }
}

/// Bounded wait for a started secondary CPU's online flag (the
/// secondary's own release-store at the end of its bring-up tail).  The
/// bound is wall-clock (CNTPCT via timer::raw_counter) because the BSP
/// spins here with IRQs masked on the dev_exec path, so the 1 kHz TICKS
/// cannot advance.  5 s is orders of magnitude past the real
/// microsecond-scale bring-up; a miss means the started CPU wedged,
/// which the caller names loudly rather than hanging the boot on it.
#[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
fn wait_cpu_online(cpu_id: usize) -> bool {
    let budget = platform::timer::raw_counter_freq().saturating_mul(5);
    let start = platform::timer::raw_counter();
    loop {
        if smp::PER_CPU[cpu_id].online.load(Ordering::Acquire) {
            return true;
        }
        if platform::timer::raw_counter().wrapping_sub(start) > budget {
            return false;
        }
        core::hint::spin_loop();
    }
}

/// SMP-04/SMP-07 (D-26): the ONE secondary-start point, run only after
/// every publish-once boot cell this config writes is live (the
/// category-3 publish-once invariant: GIC + the SGI banks, UART,
/// PL011_RANGE, PCI_DISCOVERY, DTB_VA from the arming window — plus the
/// port hooks, the tick clock and the devroot image on the dev_exec
/// path, whose prologue the caller has just run).  The release fence
/// pairs with each secondary's PSCI entry so CPU 1 observes the
/// published state.  Absent secondaries (PSCI INVALID_PARAMETERS under
/// `-smp 1` against the 2-CPU static DTBs) start nothing and skip the
/// self-check cleanly; a STARTED secondary that never publishes online
/// is a bring-up bug and panics by name.
#[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
pub(crate) fn start_secondaries_and_self_check(dt: &port::fdt::DeviceTree) {
    core::sync::atomic::fence(Ordering::Release);
    let started = smp::start_secondaries(dt);
    for cpu_id in 1..=started {
        if !wait_cpu_online(cpu_id) {
            panic!("smp: cpu {cpu_id} started via PSCI but never came online");
        }
        // One clean line per CPU from the BSP — a secondary-side print
        // could interleave torn bytes into the boot log.
        println!("smp: cpu {cpu_id} online");
    }
    if started > 0 {
        // SMP-07 boot self-check: a full-range shootdown proves the
        // remote CPU takes SGI 1 and acks through the port coordinator
        // (the coordinator waits for every online remote's ack, so a
        // delivered-but-unserviced IPI wedges here loudly instead of
        // passing silently).
        port::smp::request_shootdown(None);
        println!("smp: tlb shootdown ok");
    }
}

/// The secondary-CPU bring-up tail (SMP-04, Plan 05-22): `l.S`'s
/// `secondary_start` branches here with TPIDR_EL1 = &PER_CPU[cpu_id],
/// the BSP's published MMU state live, VBAR_EL1 installed, and this
/// CPU's 64 KiB boot stack in sp.  Init this CPU's GIC interface (SGI
/// 0/1 + PPI 30 enabled per-CPU), arm its generic timer, publish online,
/// unmask IRQs, and enter the scheduler loop on this CPU's own stack.
#[unsafe(no_mangle)]
pub extern "C" fn secondary_main(cpu_id: usize) -> ! {
    // Only virt starts secondary CPUs via PSCI; each needs its GIC interface and
    // generic timer armed before entering the scheduler.
    #[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
    {
        // Mirror init_vm's CPACR_EL1.FPEN fix-up on this CPU: PSCI CPU_ON
        // enters the secondary at EL1 with FPEN at its reset value (trap
        // all FP/SIMD), and only the BSP's init_vm wrote TrapNothing —
        // this CPU's first EL0 process (or an EL1 FP save/restore in its
        // sched loop) would trap EC=0x07 (FloatSimd) otherwise.
        use aarch64_cpu::registers::Writeable;
        aarch64_cpu::registers::CPACR_EL1
            .write(aarch64_cpu::registers::CPACR_EL1::FPEN::TrapNothing);
        // SAFETY: isb is a pure context-synchronization barrier (no memory
        // operands) — the FPEN write must be visible to subsequent
        // instructions (init_vm's precedent).
        unsafe { core::arch::asm!("isb") };
        platform::gic::init_secondary_cpu();
        platform::timer::init_secondary();
    }
    // Publish online (Release inside mark_online) — the BSP's boot
    // self-check spins on this flag before it sends the SGI 1 proof.
    smp::mark_online(cpu_id);
    // This CPU's scheduler stack IS its boot-stack slot: park_context
    // (enter_sched_loop_from_boot's swtch source) never resumes, so the
    // slot is free; the seed point is this tail's own sp (its frame
    // stays abandoned above the scheduler's frames).  CPU 0's 0 default
    // names the legacy interrupt stack instead.
    smp::this_cpu().sched_stack_top.store(trap::current_sp(), Ordering::Relaxed);
    // IRQs stay MASKED into the scheduler loop (the CPU-0 shape: its
    // loop is entered from a trap entry).  The loop's idle arm briefly
    // unmasks for wfi, which is where this CPU first takes its tick/SGI
    // 0/SGI 1 — arming the timer PPI and the per-CPU GIC interface above
    // makes that first delivery land in a valid handler.  Unmasking
    // here instead left the pick_next→trap_return handoff interruptible,
    // which let an IRQ rewrite PerCpu.cur_frame with an EL1h frame on the
    // scheduler stack (see trap::mask_irq / sched_loop).
    proc::enter_sched_loop_from_boot()
}

mod runtime;

/// The console's clock (`port::console`): what an `iprint!` bounds its
/// wait for its lock by — the generic counter (CNTPCT_EL0) in
/// microseconds at CNTFRQ_EL0, the counter `#c/bintime` reads.
#[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
static CONSOLE_CLOCK: port::console::ConsoleClock = port::console::ConsoleClock(console_now_us);

#[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
fn console_now_us() -> Option<u64> {
    let hz = u128::from(platform::timer::raw_counter_freq());
    // u128: a counter a few hours up, times a million, overflows u64.
    (hz > 0).then(|| (u128::from(platform::timer::raw_counter()) * 1_000_000 / hz) as u64)
}

/// The cons echo sink — the cooked-mode input echo
/// writes byte-exact through the device-write path (write_bytes's
/// Console-lock precedent; devcons never calls it under the INPUT lock).
#[cfg(all(dev_exec, any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro")))]
fn cons_echo(bytes: &[u8]) {
    port::console::write_bytes(bytes);
}

/// Boot-chain profiles walk `/boot/boot` through devroot; other non-churn
/// exec profiles start `/init`.
#[cfg(all(dev_exec, dev_bootchain))]
const BOOT_ENTRY: &[u8] = b"/boot/boot";
#[cfg(all(dev_exec, not(dev_bootchain), not(dev_churn)))]
const BOOT_ENTRY: &[u8] = b"/init";

/// Mount the initrd as devroot and open BOOT_ENTRY with OEXEC. Build the
/// complete user table before replacing TTBR0. The seeded frame unmasks IRQs
/// on return to EL0, after the first process owns its stack.
#[cfg(all(dev_exec, any(not(dev_churn), dev_bootchain)))]
fn exec_bootstrap(
    dt: &port::fdt::DeviceTree,
    initrd_img: Option<&'static [u8]>,
    bootargs: platform::bootconf::BootArgs,
) -> ! {
    let pro = exec_prologue_with_bootargs(initrd_img, bootargs.as_bytes());
    let img = pro.img;
    let root = pro.root;
    let root_env = pro.root_env;
    let slash_chan = pro.slash;
    // Exec sources the entry binary through the devroot walk/open path
    // (one mechanism).  The walk generalizes to a PATH — devroot's walk
    // is single-component, so loop it over the entry path's components
    // ("/boot/boot" walks boot→boot).
    let entry_path = BOOT_ENTRY;
    let entry_str = core::str::from_utf8(entry_path).unwrap_or("?");
    let mut entry_chan = slash_chan.dup();
    let mut leaf: &[u8] = entry_path;
    for comp in entry_path.split(|&b| b == b'/').filter(|c| !c.is_empty()) {
        leaf = comp;
        entry_chan = match root.walk(&entry_chan, comp) {
            Ok(c) => c,
            Err(err) => panic!("devroot: walk {entry_str}: {err}"),
        };
    }
    let entry_open = match root.open(&entry_chan, port::devroot::OEXEC) {
        Ok(c) => c,
        Err(err) => panic!("devroot: open {entry_str}: {err}"),
    };
    let bin = match root.entry(&entry_open) {
        Ok(bin) => bin,
        Err(err) => panic!("devroot: {entry_str} entry: {err}"),
    };
    println!("devroot: {entry_str} open ({} bytes)", bin.length);

    // Build the first process and exec the entry: a.out parse + segment
    // record + the eager data/bss pages + exactly
    // two eager stack-side pages (the seed stack and the zeroed Tos page) +
    // the forkret frame.  Text/stack/tos fault in.
    // argv is [boot] — the kernel-seeded env group above is
    // THE method-selection mechanism (boot's rootserver reads
    // #e/nobootprompt before any argv fallback).
    let name = core::str::from_utf8(leaf).unwrap_or("?");
    let argv: &[&[u8]] = &[leaf];
    println!("exec: new_user_proc");
    let mut proc = proc::new_user_proc(name).unwrap_or_else(|err| panic!("proc: {err}"));
    println!("exec: proc ready");
    // The first process's namespace root — slash and dot both
    // start at the devroot attach (the donor's slash/dot; rfork inherits
    // them, exec preserves them).  Every later proc gets its own Chan value
    // naming the same tree.
    proc.slash = Some(slash_chan.dup());
    proc.dot = Some(slash_chan);
    // pid 1 runs in the seeded ROOT env group (assigned
    // explicitly — the slash/dot seeding's twin; Proc::new's fresh empty
    // group is the never-seeded default).
    proc.env_group = root_env;
    println!("exec: exec_into");
    exec::exec_into(&mut proc, img, &bin, name, argv)
        .unwrap_or_else(|err| panic!("exec: {entry_str}: {err}"));
    println!("exec: exec_into ok");
    // SAFETY: proc.frame names the seeded forkret frame on the proc's
    // freshly-mapped kstack (exec_into's construction); read-only here.
    let frame = unsafe { &*proc.frame };
    let argv_print: alloc::vec::Vec<&str> =
        argv.iter().map(|a| core::str::from_utf8(a).unwrap_or("?")).collect();
    println!(
        "exec: entering EL0 pc={:#x} sp={:#x} path={entry_str} argv={argv_print:?}",
        frame.pc(),
        frame.sp()
    );

    // The proc's fully-built root table REPLACES
    // the TTBR0 identity map.  Order: the table is complete (its
    // recursive slot-511 self-entry was written at construction and the seed
    // pages are mapped) BEFORE the switch; the console print immediately
    // after proves all runtime MMIO is TTBR1-side — a dead console here is
    // an instant visible failure.
    // SAFETY: the proc's root table is fully built (the recursive
    // self-entry + the seed pages — the complete-before-switch
    // order) and owned
    // by the proc; this is the one-way TTBR0 switch into it.
    unsafe { vm::switch(&*proc.root_table, RootPageTableType::User) };
    println!("exec: ttbr0 switched, console alive");

    let frame_ptr = proc.frame;
    // Publish current + Running + this CPU's cur_kstack (the trap_return
    // tail reconstructs SP_EL1 as frame+288 on the EL0t-bound return
    // below).  IRQs
    // stay MASKED at EL1 through the tail: the seed frame's psr=0 unmasks
    // them at EL0 via the eret's SPSR restore, so the pending tick's first
    // delivery is a clean EL0-origin IRQ on the proc's kstack — never an
    // EL1h IRQ mid-tail, whose preempt() would see "Running" and stash a
    // transient boot-stack frame over proc.frame.
    proc::activate_first(&mut proc);
    // Start the background kernel pager kproc once pid 1 is claimed (MEM-20/21).
    swap_arch::start_pager();
    #[cfg(dev_exec)]
    let _ = port::kproc::spawn_session_poller_worker();
    #[cfg(any(platform = "raspi4b", platform = "orangepi5pro"))]
    platform::board::start_usb_hotplug_kproc();
    #[cfg(platform = "raspi4b")]
    platform::board::start_wifi_kproc();
    #[cfg(platform = "raspi4b")]
    platform::board::start_wifi_poller();
    // SMP-04/SMP-07 (D-26): start the DTB-declared secondaries only NOW —
    // after the bootstrap proc is built AND claimed (activate_first
    // published it Running).  exec_into enqueues it Ready (the churn
    // consumer's contract: Ready ⟺ enqueued), so a secondary already in
    // sched_loop would steal it inside the Ready→Running window and
    // double-run pid 1 — the start must wait for the claim.  The
    // category-3 publish-once invariant holds (the arming window's GIC +
    // SGI banks, UART, PL011_RANGE, PCI_DISCOVERY, DTB_VA plus the
    // prologue's port hooks, tick clock and devroot image are all long
    // live), and the boot-time SGI 1 shootdown self-check still lands
    // before userland: pid 1 has never run when it fires.  IRQs stay
    // masked through this — wait_cpu_online's spin budget is wall-clock
    // (CNTPCT), built for the masked dev_exec tail.
    start_secondaries_and_self_check(dt);
    // SAFETY: frame_ptr names the seeded forkret frame on the proc's
    // kstack (exec_into's construction); this CPU's cur_kstack/cur_frame
    // were just published by activate_first — the single first EL0 entry.
    unsafe { trap::trap_return(frame_ptr) }
}

/// What the shared first-exec prologue hands its consumer (the
/// x86_64 17-02 ExecPrologue, plus the mounted root itself): the initrd
/// image, the mounted devroot, the root attach chan, and the seeded
/// ROOT env group.
#[cfg(dev_exec)]
pub(crate) struct ExecPrologue {
    pub(crate) img: &'static [u8],
    pub(crate) root: port::devroot::DevRoot,
    pub(crate) slash: port::dat::Chan,
    pub(crate) root_env: alloc::sync::Arc<port::mcslock::Lock<port::devenv::EnvGroup>>,
}

/// The shared first-exec prologue (exec_bootstrap's head, split out in
/// 20-09 so the churn driver's bootstrap consumes the IDENTICAL steps
/// and prints — the x86_64 17-02 split): the initrd presence check, the
/// port-device hook registrations, the ROOT env seed, and the devroot
/// mount with its root attach.  Runs entirely in the IRQ-masked boot
/// window.
///
/// The churn driver's entry (dev_churn without the boot chain) reads no
/// boot string: it seeds the compiled pairs alone, as before.
#[cfg(all(dev_exec, dev_churn))]
pub(crate) fn exec_prologue(initrd_img: Option<&'static [u8]>) -> ExecPrologue {
    exec_prologue_with_bootargs(initrd_img, &[])
}

/// Read the epoch, ticks and rate through the public `#c/bintime` path.
#[cfg(dev_exec)]
fn bintime_record() -> Option<(u64, u64, u64)> {
    let root = port::devcons::attach();
    let walked = port::devcons::walk(&root, b"bintime").ok()?;
    let mut open = port::devcons::open(&walked, port::dat::OREAD).ok()?;
    let mut record = [0u8; 24];
    let n = port::devcons::read(&mut open, &mut record, u64::MAX).ok()?;
    (n == 24).then(|| {
        let number = |at: usize| u64::from_ne_bytes(record[at..at + 8].try_into().expect("eight bytes"));
        (number(0), number(8), number(16))
    })
}

/// The clock's proof through `#c/bintime`'s own read path:
/// two records two milliseconds apart, said on the console with whether
/// the nanoseconds and the ticks advanced together — the line the gate
/// stages.
#[cfg(dev_exec)]
fn clock_selftest() {
    let Some(first) = bintime_record() else {
        println!("clock: #c/bintime does not answer");
        return;
    };
    // The record's numbers decode in the kernel's own byte order: the
    // frequency they name is the rate the clock itself reports, however
    // the bytes were read (a record read in the wrong order names a
    // byte-swapped rate).
    let own_hz = platform::rtc::bintime().map(|clock| clock.hz);
    if own_hz != Some(first.2) {
        println!(
            "clock: #c/bintime's frequency reads {} Hz where the clock says {} — the record is not in the native byte order",
            first.2,
            own_hz.unwrap_or(0)
        );
        return;
    }
    platform::rtc::wait_millis(2);
    match bintime_record() {
        Some(second) => {
            let advancing = if second.0 > first.0 && second.1 > first.1 { "advancing" } else { "NOT advancing" };
            println!(
                "clock: #c/bintime answers {} ns, {} ticks at {} Hz, then {} ns and {} ticks two milliseconds on — {advancing}",
                first.0, first.1, first.2, second.0, second.1
            );
        }
        None => println!("clock: #c/bintime answered once and not again"),
    }
}

#[cfg(dev_exec)]
pub(crate) fn exec_prologue_with_bootargs(
    initrd_img: Option<&'static [u8]>,
    bootargs: &[u8],
) -> ExecPrologue {
    let img = initrd_img.unwrap_or_else(|| {
        panic!("dev_exec: config carries no initrd image (set [qemu] initrd to target/bootfs.paq)")
    });
    port::chan::transport::set_rekey_after_from_cmdline(
        core::str::from_utf8(bootargs).unwrap_or(""),
    );

    // Diagnostic only: cache maintenance reads CTR_EL0 on the executing CPU.
    let ctr = vm::ctr_el0();
    println!("ctr_el0: {ctr:#x}");

    // devproc-lite's note-post hook — the arch-side half of the
    // /proc device (port can't see PROC_TABLE; the same dependency
    // inversion as devcons's Console::set_uart).  Before the first exec so
    // a /proc/N/note write from the very first process resolves.
    port::devproc::set_post_hook(proc::post_note);
    port::devproc::set_note_group_hooks(port::devproc::NoteGroupHooks {
        noteid: proc::proc_noteid,
        post: proc::post_note_group,
        current: proc::current_pid,
    });
    // devproc's proc-table hooks — the ps(1) data source
    // (the /proc root's live-pid listing + the per-pid status/args) and
    // init's #p/N/ctl "pri 10" record — and devcons's #c/pid hook (libc
    // getpid's read, so the pri write names the REAL pid).  Same
    // dependency inversion; NOT virt-gated (the /proc + #c surface is
    // platform-independent — the boot chain runs on every dev_exec).
    port::devproc::set_proc_hooks(port::devproc::ProcHooks {
        list: proc::proc_list_live,
        info: proc::proc_info,
        set_pri: proc::proc_set_pri,
        set_private: proc::proc_set_private,
        waitstop: proc::proc_wait_stop,
        kill: proc::proc_kill,
        ns: proc::proc_ns,
    });
    port::devcons::set_pid_hook(proc::current_pid);
    #[cfg(platform = "raspi4b")]
    port::devcons::set_reboot_hook(platform::board::reboot);
    // Register dirty tracking, freeze/thaw and snapshot hooks for `#p`.
    proc_mig::register();
    port::devcons::set_pool_stats_hook(pagealloc::pool_snapshot);
    port::devcons::set_block_stats_hook(pagealloc::block_stats);
    // devcons's clock hook: #c/bintime reports the PL031's
    // epoch and the generic timer's count from one counter read.
    port::devcons::set_clock_hook(platform::rtc::bintime);
    // ...and its other half (plan 09-10): the hostowner's writes to
    // #c/bintime — a set, a trim, the clock's rate.
    port::devcons::set_clock_adjust_hook(platform::rtc::adjust);
    // Its proof at boot, through the file's own read path.
    clock_selftest();
    // devcons's current-user hooks (20-01, the x86_64 18-02 AUTH-03
    // twin): #c/user serves the per-proc field (seeded glenda,
    // fork-copied); boot's #c/hostowner write and devcap's eve gate and
    // capuse mutation ride the same pair.  NOT dev-gated and NOT
    // platform-gated — every dev_exec platform serves #c/user, and an
    // unregistered pair prints `hooks not registered` on every read.
    port::devcons::set_user_hooks(port::devcons::UserHooks {
        current: proc::current_user,
        set: proc::set_current_user,
    });
    port::devcons::set_rename_user_hook(proc::rename_user);
    // RFNOLEGACY containment: namec asks the arch
    // whether the calling proc took bit 18; the legacy gateway's bounce
    // frames clean their cache lines through the arch hook.
    port::namec::set_no_legacy_hook(proc::current_no_legacy);
    // #m's dial seam (DIST-15 Part B): a `mount` ctl write lands in the
    // WRITING process's own namespace.
    port::attach::set_ring_hooks(port::attach::RingHooks {
        create: crate::sharedseg::create,
        alive: crate::sharedseg::alive,
        release: crate::sharedseg::release,
    });
    port::attach::set_ring_kernel_hooks(port::attach::RingKernelHooks {
        read: crate::sharedseg::ring_read,
        write: crate::sharedseg::ring_write,
    });
    // The union coordinator's route cache lives on this arch's frames, never
    // on the heap (06-11).
    port::pgrp::set_union_hooks(|layers| {
        let layers = layers
            .iter()
            .map(|(priority, soft)| {
                port::union::UnionLayer::new(b"", *priority, false, *soft)
            })
            .collect();
        port::union::UnionTable::<port::framestore::FrameStore<crate::maplog::ArchFrames>>::new(
            layers, 32,
        )
        .ok()
        .map(|table| {
            alloc::sync::Arc::new(table) as alloc::sync::Arc<dyn port::union::UnionResolver>
        })
    });
    port::mesh::set_ns_hooks(port::mesh::MeshNsHooks {
        pgrp: proc::current_pgrp,
        slash: proc::current_slash,
        dot: proc::current_dot,
    });
    port::mesh::set_fd_hooks(port::mesh::MeshFdHooks {
        resolve: proc::current_fd_resolve,
    });
    // #m leases (06-10): the shared table lives on this arch's real frames,
    // never on the heap.  Built lazily at the first accepted connection.
    port::mesh::set_lease_hooks(port::mesh::MeshLeaseHooks {
        hub: || {
            let table = port::lease::LeaseTable::<port::framestore::FrameStore<crate::maplog::ArchFrames>>::new(64)
                .map_err(|_| "mesh: lease table")?;
            Ok(alloc::sync::Arc::new(port::lease::LeaseHub::new(table))
                as alloc::sync::Arc<dyn port::lease::LeaseBroker>)
        },
    });
    port::legacy_9p::set_cache_clean_hook(cache::clean_invalidate_range);
    port::legacy_9p::reserve_bounces(2);
    // devcap's recorded-but-never-read ticks source (20-15, the x86_64
    // 18-02 registration; the devip set_clock idiom).  Gated on the cap
    // dev key: only a '#¤'-declaring config (virtcpu) can reach devcap,
    // and an unregistered hook is harmless (devcap records 0 ticks).
    #[cfg(dev_cap)]
    port::devcap::set_tick_hook(crate::platform::timer::ticks);
    #[cfg(dev_cap)]
    port::devcap::set_principal_issuer(proc::principal_issuer);

    // devpipe's block/wake hooks — a read on an empty pipe
    // parks the caller via the sched machinery; a write or close
    // wakes the queue's waiters.  Registered before the first exec so
    // boot's connectembed (pipe → fork → exec paqfs, which blocks reading
    // its end) can block the very first pipe's readers.
    // Unified kproc + block/wake hook registry:
    // kernel workers (pager) and devpipe share this single arch registration.
    port::kproc::set_hooks(port::kproc::KprocHooks {
        current: proc::pipe_current_pid,
        block: proc::pipe_block_current,
        block_for: proc::block_for,
        wake: proc::pipe_wake,
        note_pending: proc::note_pending,
        sleep_ms: proc::kproc_sleep_ms,
        yield_now: proc::kproc_yield,
        create: proc::kproc_create,
    });
    // Hardware CRC32C hook for swap units: enabled
    // whenever ID_AA64ISAR0_EL1.CRC32 >= 1; software table otherwise.
    #[cfg(not(test))]
    if registers::has_crc32() {
        port::swap::set_crc32c_hook(registers::crc32c_hw);
    }
    // Swap engine, `#c/swap` status/control hooks, and pager callbacks (MEM-21/22/23).
    swap_arch::init(core::str::from_utf8(bootargs).unwrap_or(""));
    // devmnt's contention-wait hook (06-07): a concurrent RPC caller
    // parks ~1 tick and retries (the tier-1 sweep's pipelines are the
    // first measured concurrent mount-session callers) — the same
    // injected-hook idiom (port can't see PROC_TABLE).
    port::devmnt::set_contention_hook(proc::mnt_contention_wait);
    // devether's EtherHooks (07-07) — the same shape: a data-file read
    // on an empty conversation queue parks the caller; the RX ingress
    // (the virtio-net IRQ retire's port-side entry) wakes the waiters,
    // and a TX-full write blocks until the retire readies it.  Registered
    // before the first exec; the hooks are only ever needed once a
    // userspace caller blocks on #l.
    #[cfg(dev_ether)]
    port::devether::set_hooks(port::devether::EtherHooks {
        current: proc::pipe_current_pid,
        block: proc::pipe_block_current,
        wake: proc::pipe_wake,
    });
    // `#S`'s hooks — the same pair, and the note
    // probe: a process waiting for a disk's transfer parks through it, and
    // a pending note still takes it out.
    #[cfg(dev_sd)]
    port::devsd::set_hooks(port::devsd::SdHooks {
        current: proc::pipe_current_pid,
        block: proc::pipe_block_current,
        wake: proc::pipe_wake,
        note_pending: proc::note_pending,
    });
    // devip's DevipHooks + tick source (08-04, NETIP-02) — the same
    // {current, block, wake} shape: a conv's blocked reader/writer parks
    // via the sched machinery; the seam's waker bridge and the 1 ms
    // tick's net-deadline sweep (timer.rs's cfg(dev_ip) arm) wake them.
    // The clock is the arch's generic-timer tick count (1 tick = 1 ms —
    // the smoltcp Instant bridge).  Registered before the first exec.
    #[cfg(dev_ip)]
    {
        port::devip::stack::set_hooks(port::devip::stack::DevipHooks {
            current: proc::pipe_current_pid,
            block: proc::pipe_block_current,
            block_timeout: proc::kproc_sleep_ms,
            wake: proc::pipe_wake,
            note_pending: proc::note_pending,
        });
        port::devip::stack::set_clock(crate::platform::timer::ticks);
    }
    // devdup's resolver/listing hooks and devsrv's fd resolver —
    // the `#d`/`#s` devices resolve the OPERATING proc's fd table through
    // these (port can't see PROC_TABLE — the devproc set_post_hook idiom).
    port::devdup::set_hooks(port::devdup::DupHooks {
        resolve: proc::current_fd_resolve,
        list: proc::current_fd_list,
    });
    port::devsrv::set_resolve_hook(proc::current_fd_resolve);
    // devssl's fd resolver (20-15, the x86_64 19-04 registration): the
    // "fd N" ctl verb resolves the CALLING proc's own fd table through
    // this hook (donor buftochan's fdtochan).  NOT dev-gated: namec's
    // '#D' arm is unconditional, so every dev_exec config serves #D.
    port::devssl::set_fd_resolve_hook(proc::current_fd_resolve);

    // Combine PL011 and VirtIO input. Post DEL to the readers' note groups and
    // echo only after dropping the input lock.
    #[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
    port::devcons::set_cons_hooks(port::devcons::ConsHooks {
        current: proc::current_pid,
        drain_rx: platform::devcons::cons_read,
        block: proc::cons_block_current,
        post_group: proc::post_note_group_of_members,
        echo: cons_echo,
        freeze_pending: proc::cons_freeze_pending,
    });
    // Register the DTB seed and timer jitter sources before the first
    // `/dev/random` read.
    #[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
    {
        port::devcons::set_random_hooks(port::devcons::RandomHooks {
            rng_seed: platform::devcons::rng_seed_read,
            jitter: platform::devcons::random_jitter,
        });
    }

    // The kernel-seeded ROOT env group — the ONE mechanism
    // replacing both 9k's #ec config env and an argv hint.
    // cputype feeds boot's
    // execinit path build ("/arm64/init -t"; without it boot builds
    // "//init" and dies); nobootprompt=embed selects the root-server
    // method WITHOUT the outin() prompt (rootserver reads #e/nobootprompt
    // first — a devenv failure here hangs at outin and the boot gate
    // TIMES OUT LOUDLY); readparts=0 skips the sd* partition scan
    // (boot.c partinit's getenv).  The hook + seed land BEFORE the first
    // proc exists; pid 1 gets the root group below, and rfork derives
    // every later proc's group from its parent.
    //
    // ARM-10: the DTB boot string's bootconf pairs MERGE into the
    // compiled seed -- the x86_64 mb2 cmdline (GRUB `-append`) twin,
    // carried here by /chosen/bootargs.  The compiled pairs come FIRST
    // and the loader pairs are appended after them, so loader input can
    // never replace or reorder the compiled facts (merge, never
    // replace).  An absent/empty string leaves the seed and its line
    // byte-identical to the pre-bootconf boot; a malformed one is a
    // loud panic HERE, at first boot, before boot(8) can half-run on a
    // mis-staged image.
    let bootconf = platform::bootconf::parse_bootconf_pairs(bootargs)
        .unwrap_or_else(|err| panic!("bootconf: DTB bootargs parse failed: {err:?}"));
    port::devenv::set_group_hook(proc::current_env_group);
    // `meshscale=<factor>` (D-13): default 1, clamped to 1..=1000.  The
    // normalized pair is seeded once; the raw bootconf pair is dropped so
    // the env group never sees a duplicate name.
    let meshscale = port::devenv::meshscale(
        bootconf.pairs().find(|(k, _)| *k == b"meshscale").map(|(_, v)| v),
    );
    let meshscale = alloc::format!("{meshscale}");
    let mut seed: alloc::vec::Vec<(&[u8], &[u8])> = alloc::vec![
        (b"cputype", b"arm64"),
        (b"nobootprompt", b"embed"),
        (b"readparts", b"0"),
    ];
    for (k, v) in bootconf.pairs().filter(|(k, _)| *k != b"meshscale" && !k.contains(&b'/')) {
        if let Some(slot) = seed.iter_mut().find(|(ek, _)| *ek == k) {
            slot.1 = v;
        } else {
            seed.push((k, v));
        }
    }
    seed.push((b"meshscale", meshscale.as_bytes()));
    let root_env = port::devenv::seed_root_group(&seed);
    println!("devenv: seeded cputype=arm64 nobootprompt=embed readparts=0");
    // The loader-sourced keys on their OWN line (a gate pins the merge
    // here without the compiled line's bytes ever moving).  A non-UTF-8
    // side prints <?> (the PAIRS still seed -- this print is evidence,
    // never the mechanism).
    if !bootconf.is_empty() {
        fn show(b: &[u8]) -> &str {
            core::str::from_utf8(b).unwrap_or("<?>")
        }
        port::print!("devenv: bootconf");
        for (k, v) in bootconf.pairs() {
            port::print!(" {}={}", show(k), show(v));
        }
        println!();
    }

    // The initrd paqfs is the root tree; the consumer sources its entry
    // binaries through the devroot walk/open path (one mechanism).
    let root =
        port::devroot::mount_initrd(img).unwrap_or_else(|err| panic!("devroot: mount: {err}"));
    let slash =
        root.attach_root().unwrap_or_else(|err| panic!("devroot: attach: {err}"));
    ExecPrologue { img, root, slash, root_env }
}
