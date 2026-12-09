//! `stdsuite` — r9's own tests of the std's backends, run by libtest (plan
//! 09-13, STD-07).
//!
//! One module per backend, each test one behaviour and named for it.  A
//! test that pins what r9 does not build says so in its name and its
//! comment: the not-applicable list is executable here, not a document.
//!
//! Every test runs in a process of its own, with the test's own threads:
//! libtest's subprocess-per-test (`SpawnPrimary`, the profile aborts), so
//! one test's death is that test's failure and nothing else's.  A test
//! that needs a child runs one of the `#[ignore]`d fixtures, this program
//! again, through libtest's own way of it (`support::again`).  Nothing
//! here needs a crate from the registry (TESTING.md), so no test draws a
//! random number: the data are counters.
//!
//! The venue a test may assume is the gate's (phase 9's decisions D-09 and
//! D-10): two processors, `/tmp` a `ramfs`, the loopback addressed.

mod alloc;
mod env;
mod fs;
mod harness;
mod io;
mod net;
mod os_r9;
mod pal;
mod path;
mod process;
mod support;
mod sync;
mod thread;
mod time;
