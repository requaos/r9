//! Audit T2A tests for `port::devproc`:
//! Reject `pid` values whose Qid path encoding (`pid * 16 + slot`, `slot <= 8`)
//! would overflow `u64` (panicking in debug/overflow-checked builds or wrapping
//! to alias `#p` root (`0`) / PID 1 (`16`) in wrapping builds).

use port::devproc;

#[test]
fn devproc_walk_rejects_pid_qid_overflow() {
    let root = devproc::attach();

    // 2^60 = 1152921504606846976 -> pid * 16 == 2^64 (overflows to 0, the root qid!)
    assert!(
        devproc::walk(&root, b"1152921504606846976").is_err(),
        "2^60 must be rejected instead of panicking or aliasing root qid 0"
    );

    // 2^60 + 1 -> pid * 16 wraps to 16 (aliasing PID 1!)
    assert!(
        devproc::walk(&root, b"1152921504606846977").is_err(),
        "2^60 + 1 must be rejected instead of panicking or aliasing PID 1"
    );

    // The old pid*8 maximum no longer fits.
    assert!(devproc::walk(&root, b"2305843009213693951").is_err(), "2^61 - 1 must be rejected");

    // u64::MAX = 18446744073709551615
    assert!(
        devproc::walk(&root, b"18446744073709551615").is_err(),
        "u64::MAX must be rejected"
    );

    // Largest safe pid: (u64::MAX - 15) / 16 = 1152921504606846975
    let max_ok = devproc::walk(&root, b"1152921504606846975")
        .expect("largest non-overflowing pid must walk syntactically");
    assert_eq!(max_ok.qid.path, 1152921504606846975u64 * 16);
    let ns = devproc::walk(&max_ok, b"ns").expect("walk ns under max safe pid");
    assert_eq!(ns.qid.path, 1152921504606846975u64 * 16 + 8);
}
