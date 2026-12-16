//! `/mnt/acme` served on acme's internal pipe: Harvey's `fsysproc`.

use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use r9_9p::{Fid, Handler, Qid, Result as P9Result, Stat};

use crate::fs::{AcmeAux, AcmeFs};

/// Called after a request that may have changed what the GUI shows.
pub type Notify = Box<dyn Fn() + Send>;

/// The GUI's model shared with the server thread, one request at a time.
pub struct SharedFs {
    fs: Arc<Mutex<AcmeFs>>,
    notify: Notify,
}

impl SharedFs {
    pub fn new(fs: Arc<Mutex<AcmeFs>>, notify: Notify) -> Self {
        Self { fs, notify }
    }

    fn lock(&self) -> MutexGuard<'_, AcmeFs> {
        self.fs.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn changed<T>(&self, result: T) -> T {
        (self.notify)();
        result
    }
}

impl Handler for SharedFs {
    type Aux = AcmeAux;

    fn name(&self) -> &str {
        "acme"
    }

    fn attach(&mut self, fid: &mut Fid<AcmeAux>, uname: &[u8], aname: &[u8]) -> P9Result<Qid> {
        let qid = self.lock().attach(fid, uname, aname);
        self.changed(qid)
    }

    fn clone(&mut self, from: &Fid<AcmeAux>, to: &mut Fid<AcmeAux>) -> P9Result<()> {
        Handler::clone(&mut *self.lock(), from, to)
    }

    fn walk1(&mut self, fid: &mut Fid<AcmeAux>, name: &[u8]) -> P9Result<Qid> {
        let qid = self.lock().walk1(fid, name);
        if name == b"new" { self.changed(qid) } else { qid }
    }

    fn open(&mut self, fid: &mut Fid<AcmeAux>, mode: u8) -> P9Result<(Qid, u32)> {
        self.lock().open(fid, mode)
    }

    fn read(&mut self, fid: &mut Fid<AcmeAux>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        self.lock().read(fid, offset, buf)
    }

    fn write(&mut self, fid: &mut Fid<AcmeAux>, offset: i64, data: &[u8]) -> P9Result<u32> {
        let count = self.lock().write(fid, offset, data);
        self.changed(count)
    }

    fn remove(&mut self, fid: &mut Fid<AcmeAux>) -> P9Result<()> {
        let removed = self.lock().remove(fid);
        self.changed(removed)
    }

    fn stat(&mut self, fid: &Fid<AcmeAux>) -> P9Result<Stat> {
        self.lock().stat(fid)
    }
}

/// Serve `fs` on `conn` in a thread until the conversation ends.
pub fn spawn_server<C>(
    fs: Arc<Mutex<AcmeFs>>,
    mut conn: C,
    notify: Notify,
) -> io::Result<JoinHandle<io::Result<()>>>
where
    C: Read + Write + Send + 'static,
{
    thread::Builder::new()
        .name("acme-fsys".into())
        .spawn(move || r9_9p::serve(&mut conn, &mut SharedFs::new(fs, notify)))
}
