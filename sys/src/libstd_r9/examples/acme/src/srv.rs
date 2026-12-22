//! `/mnt/acme` served on acme's internal pipe: Harvey's `fsysproc`.
//! A read of an empty `event` file is held, as Harvey's `xfideventread`
//! sleeps, and answered when the GUI queues an event; other requests are
//! answered meanwhile, and `Tflush` drops a held read. The extended
//! dialect and classic framing are both served.

use std::io::{self, Read, Write};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use r9_9p::{
    Exts, Fid, Handler, Msg, Qid, Result as P9Result, Server, Stat, VolatilityClass,
    decode_ext_msg, encode_ext_msg, read_message, write_message,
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

    fn volatility(&self, fid: &Fid<AcmeAux>) -> VolatilityClass {
        let guard = self.lock();
        let fs: &AcmeFs = &guard;
        <AcmeFs as Handler>::volatility(fs, fid)
    }

    fn stream_marked(&self, fid: &Fid<AcmeAux>) -> bool {
        let guard = self.lock();
        let fs: &AcmeFs = &guard;
        <AcmeFs as Handler>::stream_marked(fs, fid)
    }

    fn stream_open(
        &mut self,
        fid: &mut Fid<AcmeAux>,
        stream_id: u32,
        flags: u16,
        offset: u64,
    ) -> P9Result<u32> {
        let mut guard = self.lock();
        <AcmeFs as Handler>::stream_open(&mut guard, fid, stream_id, flags, offset)
    }

    fn stream_credit(
        &mut self,
        fid: &mut Fid<AcmeAux>,
        stream_id: u32,
        count: u32,
    ) -> P9Result<u32> {
        let mut guard = self.lock();
        <AcmeFs as Handler>::stream_credit(&mut guard, fid, stream_id, count)
    }
}

enum Wake {
    Request(Vec<u8>),
    Event,
    Ended(io::Result<()>),
}

fn is_wait(reply: &Msg) -> bool {
    matches!(reply, Msg::Rerror { ename, .. } if ename == EVENT_WAIT.as_bytes())
}

fn send_reply<W: Write>(
    tx: &mut W,
    reply: &Msg,
    exts: &Exts,
    was_extended: bool,
    now_extended: bool,
) -> io::Result<()> {
    let bytes = if now_extended && !was_extended && matches!(reply, Msg::Rversion { .. }) {
        reply.to_vec()
    } else if now_extended {
        encode_ext_msg(reply, exts)
    } else {
        reply.to_vec()
    };
    let Some(bytes) = bytes else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "a reply the wire cannot say"));
    };
    write_message(tx, &bytes)
}

fn send_callbacks<W: Write>(tx: &mut W, callbacks: &[Msg], extended: bool) -> io::Result<()> {
    if !extended {
        return Ok(());
    }
    for callback in callbacks {
        let Some(bytes) = encode_ext_msg(callback, &Exts::default()) else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "a reply the wire cannot say"));
        };
        write_message(tx, &bytes)?;
    }
    Ok(())
}

fn handle_request<W: Write>(
    tx: &mut W,
    server: &mut Server<SharedFs>,
    handler: &mut SharedFs,
    held: &mut Vec<Msg>,
    msg: Msg,
) -> io::Result<()> {
    if let Msg::Tflush { tag, oldtag } = msg {
        held.retain(|held| held.tag() != oldtag);
        let was_extended = server.is_extended();
        let (reply, exts) = server.handle_extended(Msg::Tflush { tag, oldtag }, handler);
        let now_extended = server.is_extended();
        send_reply(tx, &reply, &exts, was_extended, now_extended)?;
        let callbacks = server.drain_callbacks(handler);
        return send_callbacks(tx, &callbacks, now_extended);
    }
    let was_extended = server.is_extended();
    let (reply, exts) = server.handle_extended(msg.clone(), handler);
    let now_extended = server.is_extended();
    if is_wait(&reply) {
        held.push(msg);
        return Ok(());
    }
    send_reply(tx, &reply, &exts, was_extended, now_extended)?;
    let callbacks = server.drain_callbacks(handler);
    send_callbacks(tx, &callbacks, now_extended)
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
                Ok(Some(bytes)) => {
                    if wake.send(Wake::Request(bytes)).is_err() {
                        return;
                    }
                }
                Ok(None) => return drop(wake.send(Wake::Ended(Ok(())))),
                Err(err) => return drop(wake.send(Wake::Ended(Err(err)))),
            }
        }
    })?;
    let mut handler = SharedFs::new(fs.clone(), notify);
    let mut server = Server::new();
    let mut held: Vec<Msg> = Vec::new();
    let outcome = 'serve: loop {
        let Ok(wake) = inbox.recv() else { break Ok(()) };
        match wake {
            Wake::Ended(result) => break result,
            Wake::Event => {}
            Wake::Request(bytes) => {
                let extended = server.is_extended();
                let msg = if extended {
                    let Some((msg, _frame)) = decode_ext_msg(&bytes) else {
                        break 'serve Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "a message that is not one",
                        ));
                    };
                    msg
                } else {
                    let Some((msg, _)) = Msg::decode(&bytes) else {
                        break 'serve Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "a message that is not one",
                        ));
                    };
                    msg
                };
                if extended && matches!(msg, Msg::RleaseAck { .. }) {
                    let callbacks = server.drain_callbacks(&mut handler);
                    send_callbacks(&mut tx, &callbacks, true)?;
                    continue 'serve;
                }
                handle_request(&mut tx, &mut server, &mut handler, &mut held, msg)?;
            }
        }
        for msg in std::mem::take(&mut held) {
            handle_request(&mut tx, &mut server, &mut handler, &mut held, msg)?;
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
