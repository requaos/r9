//! `/mnt/acme` served on acme's internal pipe: Harvey's `fsysproc`.
//! A read of an empty `event` file is held, as Harvey's `xfideventread`
//! sleeps, and answered when the GUI queues an event; other requests are
//! answered meanwhile, and `Tflush` drops a held read.

use std::io::{self, Read, Write};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use r9_9p::{
    Fid, Handler, Msg, Qid, Result as P9Result, Server, Stat, read_message, write_message,
};

use crate::fs::{AcmeAux, AcmeFs, EVENT_WAIT};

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

    fn clunked(&mut self, fid: Fid<AcmeAux>) {
        self.lock().clunked(fid);
    }
}

enum Wake {
    Request(Msg),
    Event,
    Ended(io::Result<()>),
}

fn is_wait(reply: &Msg) -> bool {
    matches!(reply, Msg::Rerror { ename, .. } if ename == EVENT_WAIT.as_bytes())
}

/// Serve `fs` from `rx` to `tx` until the conversation ends.
pub fn serve<R, W>(fs: Arc<Mutex<AcmeFs>>, mut rx: R, mut tx: W, notify: Notify) -> io::Result<()>
where
    R: Read + Send + 'static,
    W: Write,
{
    let (wake, inbox) = mpsc::channel();
    let events = wake.clone();
    fs.lock().unwrap_or_else(|p| p.into_inner()).event_waker = Some(Box::new(move || {
        let _ = events.send(Wake::Event);
    }));
    let reader = thread::Builder::new().name("acme-fsys-rx".into()).spawn(move || {
        loop {
            match read_message(&mut rx, 1 << 20) {
                Ok(Some(bytes)) => match Msg::decode(&bytes) {
                    Some((msg, _)) => {
                        if wake.send(Wake::Request(msg)).is_err() {
                            return;
                        }
                    }
                    None => {
                        let bad =
                            io::Error::new(io::ErrorKind::InvalidData, "a message that is not one");
                        let _ = wake.send(Wake::Ended(Err(bad)));
                        return;
                    }
                },
                Ok(None) => return drop(wake.send(Wake::Ended(Ok(())))),
                Err(err) => return drop(wake.send(Wake::Ended(Err(err)))),
            }
        }
    })?;
    let mut handler = SharedFs::new(fs.clone(), notify);
    let mut server = Server::new();
    let mut held: Vec<Msg> = Vec::new();
    let outcome = loop {
        let Ok(wake) = inbox.recv() else { break Ok(()) };
        match wake {
            Wake::Ended(result) => break result,
            Wake::Event => {}
            Wake::Request(Msg::Tflush { tag, oldtag }) => {
                held.retain(|msg| msg.tag() != oldtag);
                let reply = server.handle(Msg::Tflush { tag, oldtag }, &mut handler);
                write_message(&mut tx, &reply.to_vec().unwrap_or_default())?;
            }
            Wake::Request(msg) => {
                let reply = server.handle(msg.clone(), &mut handler);
                if is_wait(&reply) {
                    held.push(msg);
                } else {
                    write_message(&mut tx, &reply.to_vec().unwrap_or_default())?;
                }
            }
        }
        for msg in std::mem::take(&mut held) {
            let reply = server.handle(msg.clone(), &mut handler);
            if is_wait(&reply) {
                held.push(msg);
            } else {
                write_message(&mut tx, &reply.to_vec().unwrap_or_default())?;
            }
        }
    };
    server.close(&mut handler);
    fs.lock().unwrap_or_else(|p| p.into_inner()).event_waker = None;
    drop(reader);
    outcome
}

/// Serve `fs` on a reader and writer in a thread until the conversation ends.
pub fn spawn_server<R, W>(
    fs: Arc<Mutex<AcmeFs>>,
    rx: R,
    tx: W,
    notify: Notify,
) -> io::Result<JoinHandle<io::Result<()>>>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    thread::Builder::new().name("acme-fsys".into()).spawn(move || serve(fs, rx, tx, notify))
}
