#![feature(alloc_error_handler)]
#![feature(sync_unsafe_cell)]
#![cfg_attr(not(any(test)), no_std)]
#![cfg_attr(not(test), no_main)]
#![allow(clippy::upper_case_acronyms)]
#![forbid(unsafe_op_in_unsafe_fn)]

extern crate alloc;

mod allocator;
mod cache;
#[allow(dead_code)]
mod dma;
mod exec;
#[allow(dead_code)]
mod fpu;
mod pagealloc;
mod platform;
#[allow(dead_code)]
mod proc;
mod rfork;
mod runtime;
mod sbi;
mod smp;
mod swtch;
mod syscall;
#[allow(dead_code)]
mod timer;
#[allow(dead_code)]
mod trap;
#[allow(dead_code)]
mod uart16550;
mod usermem;
#[allow(dead_code)]
mod vm;

use alloc::vec::Vec;

use port::println;

use crate::platform::{devcons, platform_init};

#[cfg(not(test))]
core::arch::global_asm!(include_str!("l.S"));

#[unsafe(no_mangle)]
pub extern "C" fn main9(hartid: usize, dtb_ptr: usize) -> ! {
    // Anchor this hart's tp before any port::smp hook can run.
    let cpu = smp::init_bsp(hartid);

    // 261103-p64 (fdt internalization — fdt::from_usize is gone): the
    // two-pass construction inlines here (header prefix → totalsize →
    // full slice).
    // SAFETY: dtb_ptr names the live, mapped DTB (the boot contract).
    let dt = unsafe {
        let prefix = core::slice::from_raw_parts(dtb_ptr as *const u8, port::fdt::FDT_HEADER_SIZE);
        let total = port::fdt::DeviceTree::header_totalsize(prefix).unwrap();
        port::fdt::DeviceTree::new(core::slice::from_raw_parts(dtb_ptr as *const u8, total))
            .unwrap()
    };
    crate::devcons::init(&dt);
    fpu::init(
        platform::board::cpu_has_extension(&dt, "f"),
        platform::board::cpu_has_extension(&dt, "v"),
    );

    // Sv39 identity map (Svpbmt IO for MMIO, cacheable RAM, W^X kernel
    // sections) before any device or heap-backed structure is touched.
    if let Err(err) = platform::memmap::init(&dt) {
        println!("riscv64: VMM init FAILED: {err}");
        #[cfg(not(test))]
        sbi::shutdown();
    }
    trap::init();
    let _ = cpu;

    smp::register_port_smp();
    trap::enable_irq_source(trap::SIE_SSIE | trap::SIE_SEIE);
    if let Err(err) = platform_init(&dt, hartid) {
        println!("riscv64: platform init FAILED: {err}");
        #[cfg(not(test))]
        sbi::shutdown();
    }
    #[cfg(platform = "orangepi_rv2")]
    platform::devices_init(&dt);
    install_swap_stats();

    println!();
    println!("r9 from the Internet");
    println!("Domain0 Boot HART = {hartid}");
    println!("DTB found at: {dtb_ptr:#x}");

    let smp_ok = smp_self_check(hartid, cpu);
    if smp_ok {
        println!(
            "riscv64: SMP self-check ok hart={hartid} cpu={cpu} online={}",
            port::smp::num_online_cpus()
        );
    } else {
        println!("riscv64: SMP self-check FAILED hart={hartid} cpu={cpu}");
        #[cfg(not(test))]
        sbi::shutdown();
    }

    let rfork_ok = rfork_self_check();
    if rfork_ok {
        println!(
            "riscv64: rfork self-check ok supported={:#x} nolegacy={:#x} stack={:#x}",
            rfork::RFORK_SUPPORTED,
            port::rfork::RFNOLEGACY,
            port::rfork::RFSTACK
        );
    } else {
        println!("riscv64: rfork self-check FAILED");
        #[cfg(not(test))]
        sbi::shutdown();
    }

    let svpbmt_hw = platform::board::cpu_has_extension(&dt, "svpbmt");
    let vm_ok = vmm_self_check(svpbmt_hw);
    println!(
        "riscv64: VMM Sv39 {} (svpbmt={}, wx=ok)",
        ok(vm_ok),
        if svpbmt_hw { "io/nc" } else { "pma-fallback" }
    );
    if !vm_ok {
        println!("riscv64: VMM self-check FAILED");
    }

    let cache_ok = cache_self_check();
    println!(
        "riscv64: Zicbom {} block={}",
        ok(cache_ok),
        cache::block_size()
    );
    if !cache_ok {
        println!("riscv64: Zicbom self-check FAILED");
    }

    let initrd = initrd_range(&dt);
    // Low-2 GiB DMA pool planning from DTB memory minus kernel/DTB/reserved.
    let mut excluded: Vec<(u64, u64)> = Vec::new();
    let (kstart, kend) = platform::memmap::kernel_image_range();
    excluded.push((kstart, kend));
    excluded.push((dtb_ptr as u64, dtb_ptr as u64 + dt.size() as u64));
    for r in platform::board::reserved_ranges(&dt) {
        excluded.push(r);
    }
    if let Some((start, end)) = initrd {
        excluded.push((start, end));
    }
    let mem_ranges = platform::board::memory_ranges(&dt);
    let window = dma::select_window_for_policy(
        &mem_ranges,
        &excluded,
        dma::DEFAULT_POOL_PAGES,
        platform::board::requires_low_2g_dma(),
    );
    #[cfg_attr(
        not(all(feature = "drv-dwc-pcie", feature = "drv-nvme", not(platform = "orangepi_rv2"))),
        allow(unused_mut)
    )]
    let (mut dma_pool, dma_ok) = match window {
        Some(w) => match dma::DmaPool::from_window(w) {
            Ok(pool) => (pool, true),
            Err(_) => (dma::DmaPool::new(0x1000_0000, 16, false).unwrap(), false),
        },
        None => (dma::DmaPool::new(0x1000_0000, 16, false).unwrap(), false),
    };
    println!(
        "riscv64: DMA pool {} base={:#x} pages={} low2g={}",
        ok(dma_ok),
        dma_pool.base(),
        dma_pool.pages(),
        if dma_pool.low_2g() { "yes" } else { "no" }
    );
    if !dma_ok {
        println!("riscv64: DMA pool self-check FAILED");
        if platform::board::requires_low_2g_dma() {
            println!("riscv64: low-2GiB DMA pool is mandatory on this platform");
            #[cfg(not(test))]
            sbi::shutdown();
        }
    }
    let mut frame_excluded = excluded.clone();
    if dma_ok {
        frame_excluded.push((
            dma_pool.base(),
            dma_pool.base() + (dma_pool.pages() as u64) * dma::DMA_PAGE_SIZE as u64,
        ));
    }
    pagealloc::init(&mem_ranges, &frame_excluded);
    register_hooks();

    // Timer self-check exercises stvec/SIE/interrupt return end-to-end.
    let (timer_ok, timer_ticks) = timer::self_check();
    println!(
        "riscv64: timer {} mode={} freq={} ticks={}",
        ok(timer_ok),
        timer::mode_name(),
        timer::timebase_hz(),
        timer_ticks
    );
    if !timer_ok {
        println!("riscv64: timer self-check FAILED");
    }
    #[cfg(feature = "drv-plic")]
    {
        let rx_bytes = devcons::rx_bytes();
        println!(
            "riscv64: PLIC ok base={:#x} ndev={} irq={} uart_rx={}",
            platform::plic::base(),
            platform::plic::ndev(),
            platform::plic::uart_irq(),
            rx_bytes
        );
    }

    // FPU save/restore + lazy RVV first-use trap + vector save/restore.
    let (fp_ok, rvv_checked) = fpu::self_check();
    println!(
        "riscv64: FPU {} fpu={} rvv={} lazy_traps={}",
        ok(fp_ok),
        if fpu::fp_present() { "yes" } else { "no" },
        if !fpu::vector_present() {
            "absent"
        } else if rvv_checked {
            "ok"
        } else {
            "absent"
        },
        fpu::lazy_vector_traps()
    );
    if !fp_ok {
        println!("riscv64: FPU self-check FAILED");
    }

    // Trap/syscall/proc/exec/fork/await proof in U-mode (legacy smoke
    // harness when no initrd is supplied; an initrd boots real userland
    // below instead).
    trap::mask_irq();
    if initrd.is_none() {
        let proc_result = proc::run_init(&exec::test_program_elf());
        let pstats = proc::stats();
        let proc_ok = matches!(proc_result, Ok(49))
            && pstats.created == 2
            && pstats.forked == 1
            && pstats.exits == 2
            && pstats.awaits == 1;
        match proc_result {
            Ok(status) => println!(
                "riscv64: proc/exec {} init_exit={} procs={} forks={} exits={} awaits={}",
                ok(proc_ok),
                status,
                pstats.created,
                pstats.forked,
                pstats.exits,
                pstats.awaits
            ),
            Err(err) => println!("riscv64: proc/exec FAILED: {err}"),
        }
        if !proc_ok {
            println!("riscv64: proc/exec self-check FAILED");
        }
    }

    // OpenSBI HSM secondary hart bring-up + SBI IPI round-trip.
    let harts = platform::board::cpu_ids(&dt);
    let started = smp::start_secondaries(&harts);
    let freq = timer::timebase_hz();
    let deadline = timer::read_time().saturating_add(freq / 5);
    while port::smp::num_online_cpus() < harts.len() && timer::read_time() < deadline {
        core::hint::spin_loop();
    }
    let online = port::smp::num_online_cpus();
    let mut ipi_ok = true;
    if online > 1 {
        let before = smp::secondary_ipi_count();
        let target = if hartid == 1 && harts.len() > 1 {
            harts.iter().copied().find(|&h| h != hartid).unwrap_or(0)
        } else {
            harts.iter().copied().find(|&h| h != hartid).unwrap_or(0)
        };
        port::smp::send_resched_ipi(target);
        let ipi_deadline = timer::read_time().saturating_add(freq / 10);
        while smp::secondary_ipi_count() <= before && timer::read_time() < ipi_deadline {
            core::hint::spin_loop();
        }
        ipi_ok = smp::secondary_ipi_count() > before;
    }
    let hsm_ok = online >= harts.len().max(1) && (harts.len() <= 1 || ipi_ok);
    println!(
        "riscv64: HSM SMP {} harts={} online={} started={} ipi={}",
        ok(hsm_ok),
        harts.len(),
        online,
        started,
        if online > 1 { ok(ipi_ok) } else { "n/a" }
    );
    if !hsm_ok {
        println!("riscv64: HSM SMP self-check FAILED");
    }

    // PCIe ECAM discovery + read-only drivers::nvme bind/probe on QEMU virt.
    #[cfg(all(feature = "drv-dwc-pcie", feature = "drv-nvme", not(platform = "orangepi_rv2")))]
    {
        match platform::pci::probe_nvme(&dt) {
            Ok(Some((probe, _caps))) => {
                println!(
                    "riscv64: PCIe ECAM ok nvme={:04x}:{:04x} at {:02x}:{:02x}.{} bar={:#x} size={:#x}",
                    probe.vendor_id,
                    probe.device_id,
                    probe.bus,
                    probe.dev,
                    probe.func,
                    probe.bar_addr,
                    probe.bar_size
                );
                match platform::nvme::probe_and_bind(&dt, &mut dma_pool) {
                    Ok(Some(rep)) => {
                        if rep.namespace_present {
                            println!(
                                "riscv64: NVMe read-only probe {} model=\"{}\" serial=\"{}\" fw=\"{}\" nsze={} block={} read_ok={} dma={:#x} low2g={}",
                                ok(rep.read_ok),
                                rep.model,
                                rep.serial,
                                rep.firmware,
                                rep.nsze,
                                rep.block_size,
                                ok(rep.read_ok),
                                rep.dma_base,
                                if rep.low_2g { "yes" } else { "no" }
                            );
                            if !rep.read_ok {
                                println!("riscv64: NVMe read-only probe FAILED");
                            }
                        } else {
                            println!(
                                "riscv64: NVMe read-only probe ok model=\"{}\" serial=\"{}\" fw=\"{}\" namespace=absent dma={:#x} low2g={}",
                                rep.model,
                                rep.serial,
                                rep.firmware,
                                rep.dma_base,
                                if rep.low_2g { "yes" } else { "no" }
                            );
                        }
                    }
                    Ok(None) => println!("riscv64: NVMe absent"),
                    Err(err) => println!("riscv64: NVMe FAILED: {err}"),
                }
            }
            Ok(None) => println!("riscv64: PCIe ECAM ok nvme=absent"),
            Err(err) => println!("riscv64: PCIe ECAM FAILED: {err}"),
        }
    }

    if let Some((start, end)) = initrd {
        boot_userland(&dt, start, end);
    }

    println!("riscv64: boot smoke complete");
    #[cfg(not(test))]
    sbi::shutdown();
    #[cfg(test)]
    loop {}
}

fn initrd_range(dt: &port::fdt::DeviceTree) -> Option<(u64, u64)> {
    let chosen = dt.find_by_path("/chosen")?;
    let start = dt.property(&chosen, "linux,initrd-start").and_then(|p| {
        dt.property_value_as_u64(&p)
            .or_else(|| dt.property_value_as_u32(&p).map(u64::from))
    });
    let end = dt.property(&chosen, "linux,initrd-end").and_then(|p| {
        dt.property_value_as_u64(&p)
            .or_else(|| dt.property_value_as_u32(&p).map(u64::from))
    });
    match (start, end) {
        (Some(start), Some(end)) if end > start => Some((start, end)),
        _ => None,
    }
}

fn boot_userland(dt: &port::fdt::DeviceTree, start: u64, end: u64) -> ! {
    let size = (end - start) as usize;
    // SAFETY: the DTB range was validated against RAM and the kernel's
    // identity map covers all RAM; the initrd bytes stay live for the boot.
    let img: &'static [u8] =
        unsafe { core::slice::from_raw_parts(start as *const u8, size) };
    if let Err(err) = port::devroot::mount_initrd(img) {
        println!("riscv64: devroot mount FAILED: {err}");
        #[cfg(not(test))]
        sbi::shutdown();
        #[cfg(test)]
        loop {}
    }
    let _root_env = port::devenv::seed_root_group(&[
        (b"cputype", b"riscv64"),
        (b"nobootprompt", b"embed"),
        (b"readparts", b"0"),
        (b"meshscale", b"1"),
    ]);
    println!("riscv64: devroot mounted initrd={} bytes", size);
    // Images carrying the boot program (the installer medium) let it mount
    // the root server and the writable /tmp ramfs before init.  Minimal
    // bootfs images keep their direct /init entry.
    let candidates: &[&[u8]] = &[
        b"/boot/boot",
        b"/init",
        b"/riscv64/bin/init",
        b"/riscv64/init",
        b"/bin/init",
        b"/riscv64/bin/rhello",
        b"/rhello",
        b"/riscv64/bin/inst",
    ];
    let mut chosen = None;
    for path in candidates {
        if let Ok(bytes) = exec::read_root_file(path) {
            chosen = Some((*path, bytes));
            break;
        }
    }
    let Some((path, elf)) = chosen else {
        println!("riscv64: userland entry not found in initrd");
        #[cfg(not(test))]
        sbi::shutdown();
        #[cfg(test)]
        loop {}
    };
    println!(
        "riscv64: userland exec {} bytes at {}",
        elf.len(),
        core::str::from_utf8(path).unwrap_or("?")
    );
    let mut arg_store: Vec<Vec<u8>> = Vec::new();
    if let Some(chosen) = dt.find_by_path("/chosen")
        && let Some(prop) = dt.property(&chosen, "bootargs")
        && let Some(bytes) = dt.property_value_bytes(&prop)
    {
        for tok in bytes.split(|b| b.is_ascii_whitespace()).filter(|t| !t.is_empty()) {
            arg_store.push(tok.to_vec());
        }
    }
    let mut all_args: Vec<Vec<u8>> = Vec::with_capacity(arg_store.len() + 2);
    all_args.push(path.to_vec());
    if arg_store.is_empty() && path == b"/riscv64/init" {
        // The RV2 bring-up venue is a serial terminal console.
        all_args.push(b"-t".to_vec());
    }
    all_args.extend(arg_store);
    println!("riscv64: userland args={}", all_args.len());
    let argv_vec: Vec<&[u8]> = all_args.iter().map(|a| a.as_slice()).collect();
    let argv = argv_vec.as_slice();
    match proc::spawn_init(&elf, argv) {
        Ok(pid) => {
            println!("riscv64: userland pid={pid} entering scheduler");
            match proc::run_scheduler() {
                Ok(status) => println!("riscv64: userland exited status={status}"),
                Err(err) => println!("riscv64: userland scheduler FAILED: {err}"),
            }
        }
        Err(err) => println!("riscv64: userland spawn FAILED: {err}"),
    }
    #[cfg(not(test))]
    sbi::shutdown();
    #[cfg(test)]
    loop {}
}

fn clock_hook() -> Option<port::devcons::BinTime> {
    let freq = timer::timebase_hz();
    let ticks = timer::read_time();
    let ns = ticks.saturating_mul(1_000_000_000) / freq.max(1);
    Some(port::devcons::BinTime { nsec: ns, ticks, hz: freq })
}

fn cons_current() -> u64 {
    proc::current_pid().unwrap_or(0)
}

fn cons_drain(buf: &mut [u8]) -> usize {
    crate::platform::devcons::cons_read(buf)
}

fn cons_block() {
    proc::cons_block_current();
}

fn cons_post_group(readers: &[u64], msg: &[u8]) {
    proc::post_note_group_of_members(readers, msg);
}

fn cons_echo(bytes: &[u8]) {
    port::console::write_bytes(bytes);
}

fn cons_freeze_pending() -> bool {
    false
}

fn rng_seed(_buf: &mut [u8]) -> usize {
    0
}

fn rng_jitter() -> u64 {
    timer::timebase_hz() ^ timer::read_time() ^ timer::ticks()
}

static HOOKS_ONCE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn register_hooks() {
    if HOOKS_ONCE.swap(true, core::sync::atomic::Ordering::AcqRel) {
        return;
    }
    port::devenv::set_group_hook(proc::current_env_group);
    port::devproc::set_post_hook(proc::post_note);
    port::devproc::set_note_group_hooks(port::devproc::NoteGroupHooks {
        noteid: proc::proc_noteid,
        post: proc::post_note_group,
        current: proc::current_pid_u64,
    });
    port::devproc::set_proc_hooks(port::devproc::ProcHooks {
        list: proc::proc_list_live,
        info: proc::proc_info,
        set_pri: proc::proc_set_pri,
        set_private: proc::proc_set_private,
        waitstop: proc::proc_wait_stop,
        kill: proc::proc_kill,
        ns: proc::proc_ns,
    });
    port::devcons::set_pid_hook(cons_current);
    port::devcons::set_clock_hook(clock_hook);
    port::devcons::set_user_hooks(port::devcons::UserHooks {
        current: proc::current_user,
        set: proc::set_current_user,
    });
    port::devcons::set_rename_user_hook(proc::rename_user);
    port::devcons::set_cons_hooks(port::devcons::ConsHooks {
        current: cons_current,
        drain_rx: cons_drain,
        block: cons_block,
        post_group: cons_post_group,
        echo: cons_echo,
        freeze_pending: cons_freeze_pending,
    });
    port::devcons::set_random_hooks(port::devcons::RandomHooks {
        rng_seed,
        jitter: rng_jitter,
    });
    port::namec::set_no_legacy_hook(proc::current_no_legacy);
    port::devpipe::set_hooks(port::devpipe::PipeHooks {
        current: proc::pipe_current_pid,
        block: proc::pipe_block_current,
        wake: proc::pipe_wake,
        note_pending: proc::note_pending,
    });
    port::devsd::set_hooks(port::devsd::SdHooks {
        current: proc::pipe_current_pid,
        block: proc::pipe_block_current,
        wake: proc::pipe_wake,
        note_pending: proc::note_pending,
    });
    port::devdup::set_hooks(port::devdup::DupHooks {
        resolve: proc::current_fd_resolve,
        list: proc::current_fd_list,
    });
    port::devsrv::set_resolve_hook(proc::current_fd_resolve);
    port::devssl::set_fd_resolve_hook(proc::current_fd_resolve);
}

#[cfg(not(test))]
#[unsafe(no_mangle)]
pub extern "C" fn secondary_main(hartid: usize, _opaque: usize) -> ! {
    let _ = smp::init_secondary(hartid);
    trap::init();
    trap::enable_irq_source(trap::SIE_SSIE | trap::SIE_SEIE);
    #[cfg(feature = "drv-plic")]
    platform::plic::init_secondary(hartid);
    trap::unmask_irq();
    loop {
        trap::idle_wait();
    }
}

fn ok(flag: bool) -> &'static str {
    if flag { "ok" } else { "FAIL" }
}

fn swap_snapshot() -> port::devcons::SwapSnapshot {
    let (total_pages, free_pages) = pagealloc::frame_counts();
    port::devcons::SwapSnapshot {
        total_mem_bytes: total_pages.saturating_mul(pagealloc::PAGE_SIZE),
        user_total_pages: total_pages,
        user_used_pages: total_pages.saturating_sub(free_pages),
        ..port::devcons::SwapSnapshot::default()
    }
}

fn swap_kick() {}

fn swap_attach_fd(_fd: u32) -> port::Result<()> {
    Err(port::swap::NO_BLOCK_DEVICE_MSG)
}

fn swap_detach() -> port::Result<()> {
    Ok(())
}

fn install_swap_stats() {
    port::devcons::set_swap_hooks(port::devcons::SwapHooks {
        snapshot: swap_snapshot,
        kick_pager: swap_kick,
        attach_fd: swap_attach_fd,
        detach: swap_detach,
    });
}

fn vmm_self_check(svpbmt_hw: bool) -> bool {
    let Some(kernel) = vm::kernel_space() else { return false };
    let mem = vm::HeapMemory;
    let text = kernel.translate(&mem, main9 as *const () as usize as u64);
    let text_ok = text.is_some_and(|t| t.flags.x && !t.flags.w && t.flags.pbmt == vm::Pbmt::Pma);
    let mmio = kernel.translate(&mem, platform::board::mmio_probe_addr());
    let want = if svpbmt_hw { vm::Pbmt::Io } else { vm::Pbmt::Pma };
    let mmio_ok = mmio.is_some_and(|t| t.flags.pbmt == want && !t.flags.x && t.flags.r);
    let ram = kernel.translate(&mem, 0x8000_1000);
    let ram_ok = ram.is_some_and(|t| t.flags.pbmt == vm::Pbmt::Pma && t.flags.w);
    // Prove NC attribute encoding on a scratch Sv39 table.
    let mut scratch_mem = vm::HeapMemory;
    let nc_ok = match vm::Sv39::new(&mut scratch_mem) {
        Ok(mut pt) => {
            let va = vm::USER_BASE + 0x20000;
            let mapped = pt.map(
                &mut scratch_mem,
                va,
                0x9000_0000,
                vm::PageSize::Page4K,
                vm::Flags::dma_nc(),
            );
            mapped.is_ok()
                && pt
                    .translate(&scratch_mem, va)
                    .is_some_and(|t| t.flags.pbmt == vm::Pbmt::Nc)
        }
        Err(_) => false,
    };
    text_ok && mmio_ok && ram_ok && nc_ok
}

fn cache_self_check() -> bool {
    let mut buf = [0u8; 256];
    for (i, b) in buf.iter_mut().enumerate() {
        *b = i as u8;
    }
    let addr = buf.as_ptr() as usize;
    cache::clean_range(addr, buf.len());
    cache::flush_range(addr, buf.len());
    cache::invalidate_range(addr, buf.len());
    cache::zero_range(addr + 5, 100);
    let zeroed = buf[6..105].iter().all(|&b| b == 0);
    cache::sync_icache(addr, buf.len());
    zeroed && buf[0] == 0 && buf[105] == 105
}

/// Exercise the hooks the portable core registered: identity, SIE
/// save/restore, the wake seam, the rank stack, a local TLB flush, ticks
/// and an SBI IPI to this hart.
fn smp_self_check(hartid: usize, cpu: usize) -> bool {
    let anchored = smp::this_cpu().hartid() == hartid && cpu == hartid;
    let online = port::smp::num_online_cpus() >= 1;

    let saved = port::smp::irq_save_disable();
    let masked = !smp::interrupts_enabled();
    // Enable with no source armed (sie is 0), so the SIE set path is
    // exercised without taking a trap.
    port::smp::irq_restore(saved | smp::SSTATUS_SIE);
    let enabled = smp::interrupts_enabled();
    port::smp::irq_save_disable();
    port::smp::irq_restore(saved);
    let restored = smp_restored(saved);

    smp::set_wake_pending();
    let woke = smp::take_wake_pending();
    smp::set_wake_pending();
    port::smp::prepare_block();
    let wake_cleared = !smp::wake_pending();

    port::smp::rank_before_acquire(port::smp::LockRank::ProcTable, "rv_proc_table");
    port::smp::rank_before_acquire(port::smp::LockRank::PageAlloc, "rv_page_alloc");
    port::smp::rank_after_release(port::smp::LockRank::PageAlloc, "rv_page_alloc");
    port::smp::rank_after_release(port::smp::LockRank::ProcTable, "rv_proc_table");
    let rank = true;

    let t0 = port::smp::ticks();
    port::smp::local_tlb_flush(Some(0x4000));
    port::smp::local_tlb_flush(None);
    let ticks = port::smp::ticks() >= t0;

    smp::clear_software_interrupt();
    port::smp::send_resched_ipi(cpu);
    let ipi = smp::software_interrupt_pending();
    smp::clear_software_interrupt();

    println!(
        "riscv64: SMP self-check: tp={} online={} irq={} wake={} rank={} ticks={} tlb=ok ipi={}",
        ok(anchored),
        ok(online),
        ok(masked && enabled && restored),
        ok(woke && wake_cleared),
        ok(rank),
        ok(ticks),
        ok(ipi),
    );
    anchored
        && online
        && masked
        && enabled
        && restored
        && woke
        && wake_cleared
        && rank
        && ticks
        && ipi
}

/// The restore half of the SIE self-check: after restoring the pre-save
/// state, SIE must read what the save reported.
fn smp_restored(saved: usize) -> bool {
    smp::interrupts_enabled() == (saved & smp::SSTATUS_SIE != 0)
}

/// Pin the rfork contract the syscall layer will consume: standard Plan 9
/// flags parse, RFNOLEGACY and RFSTACK are live, and RFNOMNT plus a
/// conflicting pair are refused by name.
fn rfork_self_check() -> bool {
    let plan = rfork::parse(
        (port::rfork::RFPROC | port::rfork::RFMEM | port::rfork::RFSTACK | port::rfork::RFNOLEGACY)
            as u32,
    );
    let accepted = matches!(
        plan,
        Ok(plan) if plan.new_proc && plan.share_memory && plan.share_stack && plan.no_legacy
    );
    let unsupported = matches!(
        rfork::parse(port::rfork::RFNOMNT as u32),
        Err(error) if error.message() == "rfork: unsupported flags"
    );
    let conflict = matches!(
        rfork::parse((port::rfork::RFFDG | port::rfork::RFCFDG) as u32),
        Err(rfork::RforkError::BadFlags)
    );
    accepted && unsupported && conflict
}
