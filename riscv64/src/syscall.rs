//! RISC-V ecall syscall dispatch (Plan 9 wire numbers; minimal proc set).

use crate::proc;
use crate::trap::TrapFrame;

pub const SYS_EXITS: u64 = 8;
pub const SYS_SLEEP: u64 = 17;
pub const SYS_RFORK: u64 = 19;
pub const SYS_AWAIT: u64 = 47;

pub fn dispatch(frame: &mut TrapFrame) {
    port::smp::count(port::smp::CpuEvent::Syscall);
    let n = frame.syscall_nr();
    match n {
        SYS_EXITS => proc::sys_exits(frame),
        SYS_SLEEP => {
            let r = proc::sys_sleep(frame);
            frame.set_syscall_ret(r);
        }
        SYS_RFORK => {
            let r = proc::sys_rfork(frame);
            frame.set_syscall_ret(r);
        }
        SYS_AWAIT => {
            let r = proc::sys_await(frame);
            frame.set_syscall_ret(r);
        }
        _ => {
            port::iprintln!("syscall {n} unimplemented");
            frame.set_syscall_ret(-1);
        }
    }
    frame.sepc = frame.sepc.wrapping_add(4);
}
