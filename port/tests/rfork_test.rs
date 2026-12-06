//! Host-side pins for the rfork flag table (DSGN-03, DSGN-04, CORR-04).
//!
//! `port::rfork` is the one definition of the fourteen rfork flags: the
//! eleven Harvey values r9 implements, `RFNOMNT` (defined by Harvey, not
//! implemented by r9), the one bit r9 reserves (`RFNOLEGACY`, `1 << 18`),
//! and r9's `RFSTACK` (`1 << 19`, plan 09-16: the child is a thread of
//! the parent's address space; bits 20-21 are free).  The three
//! cryptographic bits r9 once reserved (`RFCKEY`, `RFROBASE`,
//! `RFRANDMEM`) were retired with software cryptographic memory by the
//! 2026-11-25 v3.0 rescope (D-02).  These tests pin the two r9 values,
//! pin the twelve Harvey values literally and in order, and prove all
//! fourteen flags are disjoint single bits.
//!
//! The arch-side half — that `RFNOMNT` and the reserved bit stay
//! outside each kernel's `RFORK_SUPPORTED` mask — lives in each arch
//! crate's `syscall.rs` (`syscall::rfork_mask_tests`), because the masks
//! stay with the kernels.

use port::rfork::*;

#[test]
fn rfork_reserved_values_are_pinned() {
    assert_eq!(RFNOLEGACY, 1 << 18);
    assert_eq!(RFSTACK, 1 << 19);
    assert_eq!(ALL[ALL.len() - 1], ("RFSTACK", RFSTACK), "the last flag declared");
}

#[test]
fn rfork_harvey_values_are_pinned() {
    let harvey: [(&str, u64); 12] = [
        ("RFNAMEG", 1 << 0),
        ("RFENVG", 1 << 1),
        ("RFFDG", 1 << 2),
        ("RFNOTEG", 1 << 3),
        ("RFPROC", 1 << 4),
        ("RFMEM", 1 << 5),
        ("RFNOWAIT", 1 << 6),
        ("RFCNAMEG", 1 << 10),
        ("RFCENVG", 1 << 11),
        ("RFCFDG", 1 << 12),
        ("RFREND", 1 << 13),
        ("RFNOMNT", 1 << 14),
    ];
    assert_eq!(&ALL[..FIRST_R9_ONLY], &harvey[..]);
    assert_eq!(RFNOMNT, 1 << 14);
    assert_eq!(ALL.len(), 14);
    assert_eq!(FIRST_R9_ONLY, 12);
    let r9_only: Vec<(&str, u64)> = ALL[FIRST_R9_ONLY..].to_vec();
    assert_eq!(
        r9_only,
        vec![("RFNOLEGACY", 1 << 18), ("RFSTACK", 1 << 19)],
        "the two r9 flags, ascending"
    );
}

#[test]
fn rfork_flags_do_not_overlap() {
    let mut seen = 0u64;
    for (name, bit) in ALL {
        assert!(bit.is_power_of_two(), "{name} is not a single bit");
        assert_eq!(seen & bit, 0, "{name} overlaps an earlier flag");
        assert!(*bit <= u32::MAX as u64, "{name} does not fit rfork's int argument");
        seen |= bit;
    }
    assert_eq!(seen, 0xc7c7f);
}
