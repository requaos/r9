//! Opt-in kernel debug prints, armed by the boot line's `debug=` pair
//! (`debug=fault,wedge,vm,proc`): `fault` prints each demand page-in, `wedge`
//! arms the idle autopsy on the desktop, where it is off by default, `vm`
//! dumps the kernel page tables at boot, and `proc` prints each process exit
//! and exec's attached-segment release.
#![cfg_attr(not(all(dev_exec, any(not(dev_churn), dev_bootchain))), allow(dead_code))]

use core::sync::atomic::{AtomicBool, Ordering};

/// The desktop idles for hours by design; a gate's timeout log keeps the dump.
const WEDGE_DEFAULT: bool = !cfg!(dev_gpu);

static FAULT: AtomicBool = AtomicBool::new(false);
static VM: AtomicBool = AtomicBool::new(false);
static PROC: AtomicBool = AtomicBool::new(false);
static WEDGE: AtomicBool = AtomicBool::new(WEDGE_DEFAULT);
static WEDGE_DUMPED: AtomicBool = AtomicBool::new(false);

/// The `debug=` items a boot line asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Flags {
    pub fault: bool,
    pub wedge: bool,
    pub vm: bool,
    pub proc: bool,
}

/// Parse every whitespace-delimited `debug=a,b` token; unknown items are ignored.
pub(crate) fn parse(cmdline: &[u8]) -> Flags {
    let mut flags = Flags::default();
    let tokens = cmdline.split(|&b| b == b' ' || b == b'\t');
    for value in tokens.filter_map(|word| word.strip_prefix(b"debug=")) {
        for item in value.split(|&b| b == b',') {
            match item {
                b"fault" => flags.fault = true,
                b"wedge" => flags.wedge = true,
                b"vm" => flags.vm = true,
                b"proc" => flags.proc = true,
                _ => {}
            }
        }
    }
    flags
}

/// Arm the flags the boot line carries (main.rs, before the first exec).
pub(crate) fn arm(cmdline: &[u8]) {
    let flags = parse(cmdline);
    FAULT.store(flags.fault, Ordering::Relaxed);
    VM.store(flags.vm, Ordering::Relaxed);
    PROC.store(flags.proc, Ordering::Relaxed);
    WEDGE.store(WEDGE_DEFAULT || flags.wedge, Ordering::Relaxed);
}

/// Whether boot dumps the kernel page tables.
pub(crate) fn vm_dump() -> bool {
    VM.load(Ordering::Relaxed)
}

/// Whether process exits and exec's segment releases print their lines.
pub(crate) fn proc_trace() -> bool {
    PROC.load(Ordering::Relaxed)
}

/// Whether a demand page-in prints its line.
pub(crate) fn fault_trace() -> bool {
    FAULT.load(Ordering::Relaxed)
}

/// Whether this idle-threshold crossing dumps: armed, and once per boot across all CPUs.
pub(crate) fn take_wedge_dump() -> bool {
    WEDGE.load(Ordering::Relaxed) && !WEDGE_DUMPED.swap(true, Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_line_arms_nothing() {
        assert_eq!(parse(b""), Flags::default());
        assert_eq!(parse(b"init=/arm64/init -c"), Flags::default());
    }

    #[test]
    fn debug_items_parse() {
        assert_eq!(parse(b"debug=fault"), Flags { fault: true, ..Flags::default() });
        assert_eq!(parse(b"debug=wedge"), Flags { wedge: true, ..Flags::default() });
        assert_eq!(parse(b"init=/arm64/init debug=wedge,fault"), Flags { fault: true, wedge: true, ..Flags::default() });
        assert_eq!(parse(b"debug=vm"), Flags { vm: true, ..Flags::default() });
        assert_eq!(parse(b"debug=proc"), Flags { proc: true, ..Flags::default() });
        assert_eq!(parse(b"debug=fault,proc"), Flags { fault: true, proc: true, ..Flags::default() });
    }

    #[test]
    fn repeated_tokens_accumulate_and_unknown_items_are_ignored() {
        assert_eq!(parse(b"debug=fault\tdebug=bogus,wedge"), Flags { fault: true, wedge: true, ..Flags::default() });
        assert_eq!(parse(b"debug= debug=, debug=faults"), Flags::default());
    }

    #[test]
    fn only_the_debug_key_counts() {
        assert_eq!(parse(b"nodebug=fault xdebug=wedge"), Flags::default());
    }

    #[test]
    fn wedge_dump_is_taken_once() {
        WEDGE.store(true, Ordering::Relaxed);
        WEDGE_DUMPED.store(false, Ordering::Relaxed);
        assert!(take_wedge_dump());
        assert!(!take_wedge_dump());
        WEDGE.store(false, Ordering::Relaxed);
        WEDGE_DUMPED.store(false, Ordering::Relaxed);
        assert!(!take_wedge_dump());
    }
}
