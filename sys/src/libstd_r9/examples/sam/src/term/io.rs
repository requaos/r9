//! What samterm's `io.c` and `plan9.c` reach outside the process for,
//! behind [`Io`] so the terminal runs against the rio window on r9 and
//! against a script in tests.  Harvey's procs feed channels and `waitforio`
//! alts over those not blocked; here one queue per resource holds what
//! arrived while that resource was blocked.

use std::collections::VecDeque;
use std::io;

use r9_draw::input::MouseEvent;

use super::gfx::{Gfx, Rect};

pub const RHOST: u32 = 0;
pub const RKEYBOARD: u32 = 1;
pub const RMOUSE: u32 = 2;
pub const RPLUMB: u32 = 3;
pub const RRESIZE: u32 = 4;

#[derive(Clone, Debug, PartialEq)]
pub enum Ev {
    Host(Vec<u8>),
    Key(char),
    Mouse(MouseEvent),
    Plumb(Vec<u8>),
    Resize,
}

impl Ev {
    pub fn res(&self) -> u32 {
        match self {
            Ev::Host(_) => RHOST,
            Ev::Key(_) => RKEYBOARD,
            Ev::Mouse(_) => RMOUSE,
            Ev::Plumb(_) => RPLUMB,
            Ev::Resize => RRESIZE,
        }
    }
}

/// A cursor image as `/dev/cursor` takes it.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Cursor {
    pub offset: (i32, i32),
    pub clr: [u8; 32],
    pub set: [u8; 32],
}

/// samterm's way out of every blocking call: the host went away.
#[derive(Debug, Eq, PartialEq)]
pub struct Halt;

pub type T<X> = Result<X, Halt>;

pub trait Io {
    /// The next event of a resource in `allow` (a bit mask); `None` when
    /// nothing more will ever come (the host pipe is gone).
    fn next(&mut self, allow: u32) -> Option<Ev>;
    /// `nbrecv` on the keyboard.
    fn poll_key(&mut self) -> Option<char>;
    /// `nbrecv` on the plumber.
    fn poll_plumb(&mut self) -> Option<Vec<u8>>;
    fn host_write(&mut self, b: &[u8]) -> io::Result<()>;
    /// `flushimage`: load what changed into the window.
    fn flush(&mut self, g: &mut Gfx);
    /// `getwindow` after a resize: the window's new rectangle.
    fn reattach(&mut self) -> Option<Rect>;
    fn set_cursor(&mut self, c: Option<&Cursor>);
    /// `snarfswap`: put `fromsam` in /dev/snarf and return what was there.
    fn snarf_swap(&mut self, fromsam: &[u8], max: usize) -> Option<Vec<u8>>;
    /// Is the plumber's send file open (`plumbfd >= 0`)?
    fn can_plumb(&self) -> bool;
    fn plumb_send(&mut self, msg: &[u8]);
}

/// Per-resource queues in front of a source of events.
#[derive(Default)]
pub struct Queues {
    q: [VecDeque<Ev>; 5],
}

impl Queues {
    pub fn push(&mut self, e: Ev) {
        self.q[e.res() as usize].push_back(e);
    }

    pub fn take(&mut self, allow: u32) -> Option<Ev> {
        // alt picks among ready channels; take them in Harvey's enum order.
        for r in [RPLUMB, RHOST, RKEYBOARD, RMOUSE, RRESIZE] {
            if allow & (1 << r) != 0
                && let Some(e) = self.q[r as usize].pop_front()
            {
                return Some(e);
            }
        }
        None
    }

    pub fn take_res(&mut self, r: u32) -> Option<Ev> {
        self.q[r as usize].pop_front()
    }
}

/// A scripted terminal world for tests: events in order, host writes and
/// cursor/snarf/plumb traffic recorded.
pub struct Script {
    pub events: Queues,
    pub order: VecDeque<Ev>,
    pub host_out: Vec<u8>,
    pub cursors: Vec<Option<Cursor>>,
    pub snarf: Vec<u8>,
    pub plumbed: Vec<Vec<u8>>,
    pub plumber: bool,
    pub flushes: usize,
    pub rect: Rect,
}

impl Script {
    pub fn new(rect: Rect, evs: Vec<Ev>) -> Self {
        Self {
            events: Queues::default(),
            order: evs.into(),
            host_out: Vec::new(),
            cursors: Vec::new(),
            snarf: Vec::new(),
            plumbed: Vec::new(),
            plumber: false,
            flushes: 0,
            rect,
        }
    }

    pub fn feed(&mut self, e: Ev) {
        self.order.push_back(e);
    }
}

impl Io for Script {
    fn next(&mut self, allow: u32) -> Option<Ev> {
        loop {
            if let Some(e) = self.events.take(allow) {
                return Some(e);
            }
            let e = self.order.pop_front()?;
            self.events.push(e);
        }
    }

    fn poll_key(&mut self) -> Option<char> {
        if let Some(Ev::Key(c)) = self.events.take_res(RKEYBOARD) {
            return Some(c);
        }
        if let Some(Ev::Key(_)) = self.order.front()
            && let Some(Ev::Key(c)) = self.order.pop_front()
        {
            return Some(c);
        }
        None
    }

    fn poll_plumb(&mut self) -> Option<Vec<u8>> {
        match self.events.take_res(RPLUMB) {
            Some(Ev::Plumb(b)) => Some(b),
            _ => None,
        }
    }

    fn host_write(&mut self, b: &[u8]) -> io::Result<()> {
        self.host_out.extend_from_slice(b);
        Ok(())
    }

    fn flush(&mut self, g: &mut Gfx) {
        if g.take_dirty().is_some() {
            self.flushes += 1;
        }
    }

    fn reattach(&mut self) -> Option<Rect> {
        Some(self.rect)
    }

    fn set_cursor(&mut self, c: Option<&Cursor>) {
        self.cursors.push(c.copied());
    }

    fn snarf_swap(&mut self, fromsam: &[u8], max: usize) -> Option<Vec<u8>> {
        let mut old = std::mem::replace(&mut self.snarf, fromsam.to_vec());
        old.truncate(max.saturating_sub(1));
        Some(old)
    }

    fn can_plumb(&self) -> bool {
        self.plumber
    }

    fn plumb_send(&mut self, msg: &[u8]) {
        self.plumbed.push(msg.to_vec());
    }
}

#[cfg(target_os = "r9")]
pub use live::Live;

#[cfg(target_os = "r9")]
mod live {
    use std::fs::{File, OpenOptions};
    use std::io::{self, Read, Write};
    use std::sync::mpsc::{Receiver, Sender, channel};

    use r9_draw::display::{Display, FsDrawTransport};
    use r9_draw::input::{Keyboardctl, Mousectl};

    use super::{Cursor, Ev, Io, Queues, RKEYBOARD, RPLUMB};
    use crate::term::gfx::{Gfx, Rect};

    /// The rio window: /dev/draw through r9-draw, /dev/mouse, /dev/cons,
    /// the host on fd 0/1, /dev/snarf, /dev/cursor and the plumber.
    pub struct Live {
        pub display: Display<FsDrawTransport>,
        rx: Receiver<Option<Ev>>,
        queues: Queues,
        closed: bool,
        host: io::Stdout,
        cursor: Option<File>,
        plumb: Option<File>,
    }

    fn spawn<F: FnOnce(Sender<Option<Ev>>) + Send + 'static>(
        name: &str,
        tx: &Sender<Option<Ev>>,
        f: F,
    ) {
        let tx = tx.clone();
        let _ = std::thread::Builder::new().name(name.into()).spawn(move || f(tx));
    }

    impl Live {
        pub fn open() -> io::Result<Self> {
            let display = Display::<FsDrawTransport>::connect()?;
            let (tx, rx) = channel();
            spawn("samterm-host", &tx, |tx| {
                let mut stdin = io::stdin();
                let mut buf = vec![0u8; 16 * 1024];
                loop {
                    match stdin.read(&mut buf) {
                        Ok(0) | Err(_) => {
                            let _ = tx.send(None);
                            return;
                        }
                        Ok(n) => {
                            if tx.send(Some(Ev::Host(buf[..n].to_vec()))).is_err() {
                                return;
                            }
                        }
                    }
                }
            });
            spawn("samterm-mouse", &tx, |tx| {
                if let Ok(mut m) = Mousectl::open() {
                    while let Ok(ev) = m.read() {
                        let e = if ev.resized { Ev::Resize } else { Ev::Mouse(ev) };
                        if tx.send(Some(e)).is_err() {
                            return;
                        }
                    }
                }
            });
            spawn("samterm-kbd", &tx, |tx| {
                if let Ok(mut k) = Keyboardctl::open() {
                    while let Ok(c) = k.read_rune() {
                        if tx.send(Some(Ev::Key(c))).is_err() {
                            return;
                        }
                    }
                }
            });
            // plumbstart: "send" for outgoing, "edit" for incoming; no plumber without both.
            let mut plumb = r9_plumb::open("send", r9_plumb::OWRITE | r9_plumb::OCEXEC).ok();
            let edit = plumb
                .as_ref()
                .and_then(|_| r9_plumb::open("edit", r9_plumb::OREAD | r9_plumb::OCEXEC).ok());
            if edit.is_none() {
                plumb = None;
            }
            if let Some(mut edit) = edit {
                spawn("samterm-plumb", &tx, move |tx| {
                    let mut buf = vec![0u8; 16 * 1024];
                    while let Ok(n) = edit.read(&mut buf) {
                        if n == 0 {
                            return;
                        }
                        if let Some(b) = super::super::plumbformat(&buf[..n])
                            && tx.send(Some(Ev::Plumb(b))).is_err()
                        {
                            return;
                        }
                    }
                });
            }
            let cursor = OpenOptions::new().write(true).open("/dev/cursor").ok();
            Ok(Self {
                display,
                rx,
                queues: Queues::default(),
                closed: false,
                host: io::stdout(),
                cursor,
                plumb,
            })
        }

        fn pull(&mut self, block: bool) -> bool {
            let got = if block { self.rx.recv().ok() } else { self.rx.try_recv().ok() };
            match got {
                Some(Some(e)) => {
                    self.queues.push(e);
                    true
                }
                Some(None) => {
                    self.closed = true;
                    false
                }
                None => false,
            }
        }
    }

    impl Io for Live {
        fn next(&mut self, allow: u32) -> Option<Ev> {
            loop {
                while self.pull(false) {}
                if let Some(e) = self.queues.take(allow) {
                    return Some(e);
                }
                if self.closed || !self.pull(true) {
                    return None;
                }
            }
        }

        fn poll_key(&mut self) -> Option<char> {
            while self.pull(false) {}
            match self.queues.take(1 << RKEYBOARD) {
                Some(Ev::Key(c)) => Some(c),
                _ => None,
            }
        }

        fn poll_plumb(&mut self) -> Option<Vec<u8>> {
            while self.pull(false) {}
            match self.queues.take(1 << RPLUMB) {
                Some(Ev::Plumb(b)) => Some(b),
                _ => None,
            }
        }

        fn host_write(&mut self, b: &[u8]) -> io::Result<()> {
            self.host.write_all(b)?;
            self.host.flush()
        }

        fn flush(&mut self, g: &mut Gfx) {
            let Some(d) = g.take_dirty() else { return };
            if let Some((r, rgba)) = g.screen.rgba(d) {
                let _ = self.display.screen.load_rgba(r, &rgba);
                let _ = self.display.flush();
            }
        }

        fn reattach(&mut self) -> Option<Rect> {
            self.display.reattach_winname().ok()
        }

        fn set_cursor(&mut self, c: Option<&Cursor>) {
            let Some(f) = self.cursor.as_mut() else { return };
            match c {
                None => {
                    let _ = f.write(&[]);
                }
                Some(c) => {
                    let mut b = Vec::with_capacity(72);
                    b.extend_from_slice(&c.offset.0.to_le_bytes());
                    b.extend_from_slice(&c.offset.1.to_le_bytes());
                    b.extend_from_slice(&c.clr);
                    b.extend_from_slice(&c.set);
                    let _ = f.write(&b);
                }
            }
        }

        fn snarf_swap(&mut self, fromsam: &[u8], max: usize) -> Option<Vec<u8>> {
            let mut old = Vec::new();
            File::open("/dev/snarf")
                .ok()?
                .take(max.saturating_sub(1) as u64)
                .read_to_end(&mut old)
                .ok();
            if let Ok(mut f) = File::create("/dev/snarf") {
                let _ = f.write_all(fromsam);
            }
            Some(old)
        }

        fn can_plumb(&self) -> bool {
            self.plumb.is_some()
        }

        fn plumb_send(&mut self, msg: &[u8]) {
            if let Some(f) = self.plumb.as_mut() {
                let _ = f.write_all(msg);
            }
        }
    }
}
