#![forbid(unsafe_code)]

//! A port of Harvey's sam: the host (`host`, `sys/src/cmd/sam`), the
//! host/terminal protocol (`mesg`, `mesg.h`) and the terminal (`term`,
//! `sys/src/cmd/samterm`).  One binary is both: run as `samterm` it is the
//! terminal.

pub mod host;
pub mod mesg;
pub mod plumb;
pub mod term;
pub mod utf;

use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::rc::Rc;

/// A writer several ends can share, for transcripts that interleave fd 1 and 2.
#[derive(Clone, Default)]
pub struct Shared(pub Rc<RefCell<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Shared {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
    }
}

/// Run `sam -d files...` on `script`; stdout and stderr interleaved, as
/// `sam -d files <script >[2=1]` would give them.
pub fn run_d(files: &[String], script: &str) -> String {
    let out = Shared::default();
    let input: Box<dyn Read> = Box::new(io::Cursor::new(script.as_bytes().to_vec()));
    let mut sam = host::Sam::new(input, Box::new(out.clone()), Box::new(out.clone()));
    sam.open_args(files);
    sam.run();
    out.text()
}
