//! `stdsuite` exercises r9's standard library backends through libtest.
//!
//! Every test runs in a process of its own, with the test's own threads:
//! libtest's subprocess-per-test (`SpawnPrimary`, the profile aborts), so
//! one test's death is that test's failure and nothing else's.  A test
//! that needs a child runs one of the `#[ignore]`d fixtures, this program
//! again, through libtest's own way of it (`support::again`).  Nothing
//! here needs a crate from the registry (TESTING.md), so no test draws a
//! random number: the data are counters.
//!
//! Tests assume two processors, a ramfs on `/tmp` and a configured loopback.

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
