//! Harvey rio's `wplumb` (`wind.c`): the B2 `plumb` item's message and the
//! plumber's `send` port, opened on first use.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io;

use r9_plumb::{OCEXEC, OWRITE, Plumbattr, Plumbmsg};

/// Harvey rio's starting `messagesize` (`8192+IOHDRSZ`).
const MESSAGE_SIZE: usize = 8192 + 24;

/// `wplumb`'s message: from `rio`, no destination, the window's `wdir`,
/// type `text`, and `click=` when an empty selection was widened to a word.
/// `None` when the text is too large for one 9P write.
pub fn message(wdir: &str, data: &str, click: Option<usize>) -> Option<Plumbmsg> {
    if data.chars().count() > MESSAGE_SIZE - 1 - 1024 {
        return None;
    }
    let mut m = Plumbmsg::text("rio", "", wdir, data.as_bytes());
    if let Some(click) = click {
        m.attr.push(Plumbattr::new("click", &click.to_string()));
    }
    Some(m)
}

/// The plumber's `send` file, opened by `plumbopen` the first time it is needed.
pub struct PlumbPort {
    name: String,
    fd: Option<File>,
}

impl Default for PlumbPort {
    fn default() -> Self {
        Self::named("send")
    }
}

impl PlumbPort {
    /// A port `plumbopen` finds by `name` (a rooted name is opened as it is).
    pub fn named(name: &str) -> Self {
        PlumbPort { name: name.into(), fd: None }
    }

    /// Send `m`. With no plumber this fails quietly, as `wplumb` returns when
    /// `plumbopen` fails; unlike the donor's static fd, a later plumb retries the open.
    pub fn send(&mut self, m: &Plumbmsg) -> io::Result<()> {
        let fd = match &mut self.fd {
            Some(fd) => fd,
            None => self.fd.insert(r9_plumb::open(&self.name, OWRITE | OCEXEC)?),
        };
        r9_plumb::send(fd, m).map(drop)
    }
}
