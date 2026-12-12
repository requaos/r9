//! rfork(2) flag handling for riscv64 (RV-01).
//!
//! Every bit and every mask member comes from [`port::rfork`]; this module
//! owns no flag value of its own, and its accept/reject behaviour matches
//! the x86_64 and aarch64 syscall paths so the three kernels answer the
//! same request the same way.

use port::rfork;

/// The rfork flags this kernel implements.  Any bit outside the mask is
/// rejected with "rfork: unsupported flags".  `RFNOMNT` is Harvey's and
/// stays outside, as it does on the other two architectures.
pub const RFORK_SUPPORTED: u64 = rfork::RFPROC
    | rfork::RFMEM
    | rfork::RFFDG
    | rfork::RFNOWAIT
    | rfork::RFREND
    | rfork::RFNOTEG
    | rfork::RFNAMEG
    | rfork::RFCNAMEG
    | rfork::RFENVG
    | rfork::RFCENVG
    | rfork::RFCFDG
    | rfork::RFNOLEGACY
    | rfork::RFSTACK;

/// What an rfork does to one of the process's group bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupAction {
    /// The child (or the caller, for a non-RFPROC self-rfork) keeps the
    /// parent's group.
    Share,
    /// A private copy of the group.
    Copy,
    /// A fresh, empty group.
    Empty,
}

/// The flags decomposed into the actions the fork takes.  The syscall and
/// process layers the boot smoke precedes consume this instead of testing
/// raw bits again.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RforkPlan {
    pub new_proc: bool,
    pub share_memory: bool,
    pub share_stack: bool,
    pub nowait: bool,
    pub fd_group: GroupAction,
    pub name_group: GroupAction,
    pub env_group: GroupAction,
    pub note_group: bool,
    pub rendez_group: bool,
    pub no_legacy: bool,
}

/// A refused rfork, with the donor's canonical error text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RforkError {
    /// Mutually exclusive flags were asked for together.
    BadFlags,
    /// A bit outside [`RFORK_SUPPORTED`].
    UnsupportedFlags { bits: u64 },
    /// RFMEM, RFNOWAIT or RFSTACK without RFPROC.
    BadFlagsForNonRfproc,
}

impl RforkError {
    /// The message the kernel's error string carries, identical to the
    /// donor's and to the other two architectures.
    pub fn message(self) -> &'static str {
        match self {
            RforkError::BadFlags => "rfork: bad flags",
            RforkError::UnsupportedFlags { .. } => "rfork: unsupported flags",
            RforkError::BadFlagsForNonRfproc => "rfork: bad flags for non-RFPROC",
        }
    }
}

fn group(flag: u64, copy: u64, empty: u64) -> GroupAction {
    if flag & copy != 0 {
        GroupAction::Copy
    } else if flag & empty != 0 {
        GroupAction::Empty
    } else {
        GroupAction::Share
    }
}

/// Parse the caller's `int` flag into a plan.  `u32` is the width
/// discipline: rfork's argument is a 32-bit int on the wire.
pub fn parse(flag: u32) -> Result<RforkPlan, RforkError> {
    let flag = u64::from(flag);
    if flag & (rfork::RFFDG | rfork::RFCFDG) == (rfork::RFFDG | rfork::RFCFDG)
        || flag & (rfork::RFNAMEG | rfork::RFCNAMEG) == (rfork::RFNAMEG | rfork::RFCNAMEG)
        || flag & (rfork::RFENVG | rfork::RFCENVG) == (rfork::RFENVG | rfork::RFCENVG)
    {
        return Err(RforkError::BadFlags);
    }
    let unsupported = flag & !RFORK_SUPPORTED;
    if unsupported != 0 {
        return Err(RforkError::UnsupportedFlags { bits: unsupported });
    }
    let new_proc = flag & rfork::RFPROC != 0;
    let share_memory = flag & rfork::RFMEM != 0;
    let share_stack = flag & rfork::RFSTACK != 0;
    if !new_proc && flag & (rfork::RFMEM | rfork::RFNOWAIT | rfork::RFSTACK) != 0 {
        return Err(RforkError::BadFlagsForNonRfproc);
    }
    // RFSTACK shares the parent's stack pages, so it is a way to share
    // memory and rides with RFMEM.
    if share_stack && !share_memory {
        return Err(RforkError::BadFlags);
    }
    Ok(RforkPlan {
        new_proc,
        share_memory,
        share_stack,
        nowait: flag & rfork::RFNOWAIT != 0,
        fd_group: group(flag, rfork::RFFDG, rfork::RFCFDG),
        name_group: group(flag, rfork::RFNAMEG, rfork::RFCNAMEG),
        env_group: group(flag, rfork::RFENVG, rfork::RFCENVG),
        note_group: flag & rfork::RFNOTEG != 0,
        rendez_group: flag & rfork::RFREND != 0,
        no_legacy: flag & rfork::RFNOLEGACY != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use port::rfork::{
        RFCENVG, RFCFDG, RFCNAMEG, RFENVG, RFFDG, RFMEM, RFNAMEG, RFNOLEGACY, RFNOMNT, RFNOTEG,
        RFNOWAIT, RFPROC, RFREND, RFSTACK,
    };

    #[test]
    fn supported_mask_is_the_plan9_set_plus_nolegacy_and_stack() {
        assert_eq!(RFORK_SUPPORTED, 0xc3c7f, "bits 0-6, 10-13, 18 and 19");
        assert_eq!(RFORK_SUPPORTED & RFNOMNT, 0, "RFNOMNT is not implemented");
        assert_eq!(RFORK_SUPPORTED & RFNOLEGACY, RFNOLEGACY);
        assert_eq!(RFORK_SUPPORTED & RFSTACK, RFSTACK);
        // The mask is built from port::rfork alone: every member names a
        // port constant, and no bit in the set is unnamed.
        for (name, flag) in rfork::ALL {
            if *flag == RFNOMNT {
                assert_eq!(RFORK_SUPPORTED & flag, 0, "{name} stays unsupported");
            } else {
                assert_eq!(RFORK_SUPPORTED & flag, *flag, "{name} is implemented");
            }
        }
    }

    #[test]
    fn standard_plan9_flags_are_accepted() {
        let flag = RFPROC | RFNAMEG | RFENVG | RFFDG | RFNOTEG | RFREND | RFNOWAIT;
        let plan = parse(flag as u32).expect("the standard fork flags parse");
        assert!(plan.new_proc && plan.nowait);
        assert_eq!(plan.fd_group, GroupAction::Copy);
        assert_eq!(plan.name_group, GroupAction::Copy);
        assert_eq!(plan.env_group, GroupAction::Copy);
        assert!(plan.note_group && plan.rendez_group);
        assert!(!plan.share_memory && !plan.share_stack);
        assert!(!plan.no_legacy);

        for flag in [RFPROC, RFMEM, RFFDG, RFNOWAIT, RFNOTEG, RFCNAMEG, RFCENVG, RFCFDG, RFREND] {
            let combined = if flag == RFMEM { RFPROC | RFMEM } else { RFPROC | flag };
            assert!(parse(combined as u32).is_ok(), "{flag:#x} is implemented");
        }
    }

    #[test]
    fn empty_group_flags_ask_for_fresh_groups() {
        let plan = parse((RFPROC | RFCFDG | RFCNAMEG | RFCENVG) as u32).unwrap();
        assert_eq!(plan.fd_group, GroupAction::Empty);
        assert_eq!(plan.name_group, GroupAction::Empty);
        assert_eq!(plan.env_group, GroupAction::Empty);
        let plan = parse(RFPROC as u32).unwrap();
        assert_eq!(plan.fd_group, GroupAction::Share);
    }

    #[test]
    fn rfnolegacy_is_live_on_a_child_and_on_the_caller() {
        let plan = parse((RFPROC | RFNOLEGACY) as u32).expect("a child takes the containment bit");
        assert!(plan.no_legacy && plan.new_proc);
        let plan = parse(RFNOLEGACY as u32).expect("rfork_self takes it for the caller");
        assert!(plan.no_legacy && !plan.new_proc);
    }

    #[test]
    fn rfstack_needs_rfproc_and_rfmem() {
        let plan = parse((RFPROC | RFMEM | RFSTACK) as u32).expect("a thread shares the stack");
        assert!(plan.new_proc && plan.share_memory && plan.share_stack);
        assert_eq!(
            parse((RFPROC | RFSTACK) as u32),
            Err(RforkError::BadFlags),
            "RFSTACK is a way to share memory"
        );
        assert_eq!(
            parse(RFSTACK as u32),
            Err(RforkError::BadFlagsForNonRfproc),
            "and it needs RFPROC too"
        );
    }

    #[test]
    fn rfnomnt_is_rejected_as_unsupported() {
        assert_eq!(parse(RFNOMNT as u32), Err(RforkError::UnsupportedFlags { bits: RFNOMNT }));
    }

    #[test]
    fn conflicting_group_flags_are_bad_flags() {
        for pair in [RFFDG | RFCFDG, RFNAMEG | RFCNAMEG, RFENVG | RFCENVG] {
            assert_eq!(parse((RFPROC | pair) as u32), Err(RforkError::BadFlags));
        }
    }

    #[test]
    fn non_rfproc_rejects_the_child_only_flags() {
        for flag in [RFMEM, RFNOWAIT, RFSTACK] {
            assert_eq!(
                parse(flag as u32),
                Err(RforkError::BadFlagsForNonRfproc),
                "{flag:#x} is a child flag"
            );
        }
        assert!(parse((RFFDG | RFNOTEG | RFREND) as u32).is_ok(), "self-rfork is still allowed");
    }

    #[test]
    fn error_messages_match_the_other_arches() {
        assert_eq!(RforkError::BadFlags.message(), "rfork: bad flags");
        assert_eq!(
            RforkError::UnsupportedFlags { bits: 1 << 30 }.message(),
            "rfork: unsupported flags"
        );
        assert_eq!(RforkError::BadFlagsForNonRfproc.message(), "rfork: bad flags for non-RFPROC");
    }
}
