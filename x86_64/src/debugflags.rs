//! Opt-in kernel debug prints, armed by the boot line's `debug=` pair
//! (`debug=fault,wedge,proc`): `fault` prints each demand page-in, `wedge`
//! arms the idle autopsy on the desktop, where it is off by default, and
//! `proc` prints each process exit and exec's attached-segment release.

use core::sync::atomic::{AtomicBool, Ordering};

/// The desktop idles for hours by design; a gate's timeout log keeps the dump.
const WEDGE_DEFAULT: bool = !cfg!(dev_gpu);

static WEDGE: AtomicBool = AtomicBool::new(WEDGE_DEFAULT);
static WEDGE_DUMPED: AtomicBool = AtomicBool::new(false);
static PROC: AtomicBool = AtomicBool::new(false);

/// The `debug=` items a boot line asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Flags {
    pub fault: bool,
    pub wedge: bool,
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
                b"proc" => flags.proc = true,
                _ => {}
            }
        }
    }
    flags
}

/// Arm the idle autopsy and the process trace the boot line asked for (main.rs).
pub(crate) fn arm(flags: Flags) {
    WEDGE.store(WEDGE_DEFAULT || flags.wedge, Ordering::Relaxed);
    PROC.store(flags.proc, Ordering::Relaxed);
}

/// Whether process exits and exec's segment releases print their lines.
pub(crate) fn proc_trace() -> bool {
    PROC.load(Ordering::Relaxed)
}

pub(crate) fn wedge_enabled() -> bool {
    WEDGE.load(Ordering::Relaxed)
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
        assert_eq!(parse(b"init=/amd64/init -c faulttrace"), Flags::default());
    }

    #[test]
    fn debug_items_parse() {
        assert_eq!(parse(b"debug=fault"), Flags { fault: true, ..Flags::default() });
        assert_eq!(parse(b"debug=wedge"), Flags { wedge: true, ..Flags::default() });
        assert_eq!(parse(b"init=/amd64/init debug=wedge,fault"), Flags { fault: true, wedge: true, proc: false });
        assert_eq!(parse(b"debug=proc"), Flags { proc: true, ..Flags::default() });
        assert_eq!(parse(b"debug=fault,proc"), Flags { fault: true, proc: true, ..Flags::default() });
    }

    #[test]
    fn repeated_tokens_accumulate_and_unknown_items_are_ignored() {
        assert_eq!(parse(b"debug=fault\tdebug=bogus,wedge"), Flags { fault: true, wedge: true, proc: false });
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
