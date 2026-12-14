//! Audit T2A tests for `port::devproc`:
//! Reject `pid` values whose Qid path encoding (`pid * 8 + slot`, `slot <= 6`)
//! would overflow `u64` (panicking in debug/overflow-checked builds or wrapping
//! to alias `#p` root (`0`) / PID 1 (`8`) in wrapping builds).

use port::devproc;

#[test]
fn devproc_walk_rejects_pid_qid_overflow() {
    let root = devproc::attach();

    // 2^61 = 2305843009213693952 -> pid * 8 == 2^64 (overflows to 0, the root qid!)
    assert!(
        devproc::walk(&root, b"2305843009213693952").is_err(),
        "2^61 must be rejected instead of panicking or aliasing root qid 0"
    );

    // 2^61 + 1 = 2305843009213693953 -> pid * 8 wraps to 8 (aliasing PID 1!)
    assert!(
        devproc::walk(&root, b"2305843009213693953").is_err(),
        "2^61 + 1 must be rejected instead of panicking or aliasing PID 1"
    );

    // u64::MAX = 18446744073709551615
    assert!(
        devproc::walk(&root, b"18446744073709551615").is_err(),
        "u64::MAX must be rejected"
    );

    // Largest safe pid: (u64::MAX - 7) / 8 = 2305843009213693951
    let max_ok = devproc::walk(&root, b"2305843009213693951")
        .expect("largest non-overflowing pid must walk syntactically");
    assert_eq!(max_ok.qid.path, 2305843009213693951u64 * 8);
    let snap = devproc::walk(&max_ok, b"snap").expect("walk snap under max safe pid");
    assert_eq!(snap.qid.path, 2305843009213693951u64 * 8 + 6);
}
