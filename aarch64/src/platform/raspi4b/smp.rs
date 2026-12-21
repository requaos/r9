#![allow(dead_code)]

use core::sync::atomic::{AtomicU64, Ordering};

use port::fdt::DeviceTree;
use port::mem::PhysRange;

#[cfg(not(test))]
use port::println;

use crate::smp::MAX_CPUS;

/// BCM2711 armstub8 secondary-core spin-table lives in low DRAM page 0.
pub const SPIN_TABLE_BASE: u64 = 0x0000_0000;
pub const SPIN_TABLE_OFFSETS: [u64; 4] = [0xD8, 0xE0, 0xE8, 0xF0];

const PSCI_0_2_FN64_CPU_ON: u64 = 0xC400_0003;
const PSCI_RET_SUCCESS: i64 = 0;
const PSCI_RET_INVALID_PARAMETERS: i64 = -2;

static CPU_MPIDR: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(u64::MAX) }; MAX_CPUS];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PsciMethod {
    Hvc,
    Smc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecondaryBoot {
    Psci(PsciMethod),
    SpinTable,
}

pub struct PiSmpTopology {
    pub mpidrs: [Option<u64>; MAX_CPUS],
    pub release_addrs: [Option<u64>; MAX_CPUS],
    pub count: usize,
    pub boot: SecondaryBoot,
}

fn psci_method(dt: &DeviceTree) -> Option<PsciMethod> {
    let node = dt.find_by_path("/psci").or_else(|| dt.find_compatible("arm,psci").next())?;
    let method =
        dt.property(&node, "method").and_then(|prop| dt.property_value_bytes(&prop)).map(|bytes| {
            match bytes {
                b"hvc\0" => PsciMethod::Hvc,
                _ => PsciMethod::Smc,
            }
        });
    Some(method.unwrap_or(PsciMethod::Smc))
}

pub fn discover(dt: &DeviceTree) -> PiSmpTopology {
    let mut topo = PiSmpTopology {
        mpidrs: [None; MAX_CPUS],
        release_addrs: [None; MAX_CPUS],
        count: 0,
        boot: match psci_method(dt) {
            Some(method) => SecondaryBoot::Psci(method),
            None => SecondaryBoot::SpinTable,
        },
    };

    let Some(cpus) = dt.find_by_path("/cpus") else {
        return topo;
    };
    for child in dt.children(&cpus) {
        let Some(name) = dt.node_name(&child) else { continue };
        if !name.starts_with("cpu@") {
            continue;
        }
        if topo.count >= MAX_CPUS {
            println!("smp: DTB declares more than {MAX_CPUS} cpus, ignoring extras");
            break;
        }
        let Some(reg) = dt.property_reg_iter(child).next() else { continue };
        if let Some(addr) =
            dt.property(&child, "cpu-release-addr").and_then(|prop| dt.property_value_as_u64(&prop))
        {
            topo.release_addrs[topo.count] = Some(addr);
        }
        topo.mpidrs[topo.count] = Some(reg.addr);
        topo.count += 1;
    }
    topo
}

pub fn cpu_mpidr(cpu_id: usize) -> Option<u64> {
    if cpu_id >= MAX_CPUS {
        return None;
    }
    let raw = CPU_MPIDR[cpu_id].load(Ordering::Acquire);
    if raw != u64::MAX { Some(raw) } else { Some(cpu_id as u64) }
}

pub fn psci_cpu_on(
    method: PsciMethod,
    target_mpidr: u64,
    entry_pa: u64,
    context_id: u64,
) -> Result<bool, &'static str> {
    let ret: u64;
    // SAFETY: hvc/smc #0 is the architected PSCI conduit; only x0..x3 are
    // inout and clobber_abi covers the caller-saved scratch registers.
    unsafe {
        match method {
            PsciMethod::Hvc => core::arch::asm!(
                "hvc #0",
                inout("x0") PSCI_0_2_FN64_CPU_ON => ret,
                inout("x1") target_mpidr => _,
                inout("x2") entry_pa => _,
                inout("x3") context_id => _,
                clobber_abi("C"),
                options(nomem, nostack),
            ),
            PsciMethod::Smc => core::arch::asm!(
                "smc #0",
                inout("x0") PSCI_0_2_FN64_CPU_ON => ret,
                inout("x1") target_mpidr => _,
                inout("x2") entry_pa => _,
                inout("x3") context_id => _,
                clobber_abi("C"),
                options(nomem, nostack),
            ),
        }
    }
    match ret as i64 {
        PSCI_RET_SUCCESS => Ok(true),
        PSCI_RET_INVALID_PARAMETERS => Ok(false),
        other => {
            println!("psci: CPU_ON mpidr={target_mpidr:#x} returned {other}");
            Err("psci: CPU_ON failed")
        }
    }
}

pub fn spin_table_addr(cpu_id: usize, dt_release: Option<u64>) -> Option<u64> {
    match dt_release {
        Some(raw) => Some(raw),
        None => SPIN_TABLE_OFFSETS.get(cpu_id).map(|&off| SPIN_TABLE_BASE + off),
    }
}

pub fn spin_table_release(abs_addr: u64, entry_pa: u64) -> Result<(), &'static str> {
    let page = abs_addr & !0xFFF;
    let offset = (abs_addr - page) as usize;
    let range = PhysRange::with_len(page, 0x1000);
    let virt =
        crate::deviceutil::map_device_register("spin_table", range, crate::vm::PageSize::Page4K)?;
    crate::io::write_reg64(&virt, offset, entry_pa);
    // SAFETY: dsb sy orders the uncached release write to DRAM before sev wakes
    // the secondary cores waiting in armstub8 with caches/MMU off.
    unsafe {
        core::arch::asm!("dsb sy", "sev", options(nostack, preserves_flags));
    }
    Ok(())
}

#[cfg(not(test))]
unsafe extern "C" {
    static secondary_start: u8;
}

#[cfg(not(test))]
pub fn secondary_start_pa() -> u64 {
    // SAFETY: secondary_start is a link symbol; only its address is read.
    let va = unsafe { &secondary_start as *const u8 as usize };
    (va - crate::param::KZERO) as u64
}

#[cfg(test)]
pub fn secondary_start_pa() -> u64 {
    0
}

pub fn start_secondaries(dt: &DeviceTree, entry_pa: u64) -> usize {
    let topo = discover(dt);
    if let Some(mpidr) = topo.mpidrs[0] {
        CPU_MPIDR[0].store(mpidr, Ordering::Release);
    }
    let mut started = 0;
    for (cpu_id, mpidr_slot) in CPU_MPIDR.iter().enumerate().take(topo.count).skip(1) {
        let Some(mpidr) = topo.mpidrs.get(cpu_id).copied().flatten() else { continue };
        mpidr_slot.store(mpidr, Ordering::Release);
        match topo.boot {
            SecondaryBoot::Psci(method) => {
                match psci_cpu_on(method, mpidr, entry_pa, cpu_id as u64) {
                    Ok(true) => {
                        started += 1;
                        println!("smp: cpu {cpu_id} started (PSCI mpidr {mpidr:#x})");
                    }
                    Ok(false) => {}
                    Err(e) => println!("smp: cpu {cpu_id}: {e}"),
                }
            }
            SecondaryBoot::SpinTable => {
                let Some(addr) = spin_table_addr(cpu_id, topo.release_addrs[cpu_id]) else {
                    continue;
                };
                match spin_table_release(addr, entry_pa) {
                    Ok(()) => {
                        started += 1;
                        println!("smp: cpu {cpu_id} started (spin-table {addr:#x})");
                    }
                    Err(e) => println!("smp: cpu {cpu_id}: {e}"),
                }
            }
        }
    }
    started
}

pub fn send_sgi(target_cpu: usize, sgi_id: u8) {
    crate::platform::gic::send_sgi(target_cpu, sgi_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spin_table_release_addresses() {
        for cpu in 0..4 {
            assert_eq!(
                spin_table_addr(cpu, Some(SPIN_TABLE_OFFSETS[cpu])),
                Some(SPIN_TABLE_BASE + SPIN_TABLE_OFFSETS[cpu])
            );
        }
        assert_eq!(spin_table_addr(0, Some(0x1234_5678)), Some(0x1234_5678));
        assert_eq!(spin_table_addr(9, None), None);
    }
}
