#![feature(alloc_error_handler)]
#![feature(sync_unsafe_cell)]
#![cfg_attr(not(any(test)), no_std)]
#![cfg_attr(not(test), no_main)]
#![allow(clippy::upper_case_acronyms)]
#![forbid(unsafe_op_in_unsafe_fn)]

mod allocator;
mod platform;
mod rfork;
mod runtime;
mod sbi;
mod smp;
mod uart16550;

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
    platform_init();
    smp::register_port_smp();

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

    println!("riscv64: boot smoke complete");
    #[cfg(not(test))]
    sbi::shutdown();
    #[cfg(test)]
    loop {}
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

fn ok(flag: bool) -> &'static str {
    if flag { "ok" } else { "FAIL" }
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
