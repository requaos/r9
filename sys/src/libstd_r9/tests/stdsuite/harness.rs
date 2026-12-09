//! libtest itself on r9: what the rest of the suite stands on.

/// A test that passes.  The gate's and the records' reference: this test's
/// line is `test harness::a_passing_test ... ok`.
#[test]
fn a_passing_test() {}

/// A panic the test expects, under a profile that aborts.  libtest's child
/// installs a hook that exits 50 when the panic's message is the expected
/// one; the abort never happens.
#[test]
#[should_panic(expected = "the suite's own message")]
fn a_panic_the_test_expects() {
    panic!("the suite's own message");
}

/// An ignored test is counted and never run.  (Run by hand with
/// `--include-ignored`, it fails on purpose: the harness goes on to the
/// next test, which is what a test that fails may rely on.)
#[test]
#[ignore = "the harness's own check: never run by the gate"]
fn an_ignored_test() {
    panic!("an ignored test ran");
}
