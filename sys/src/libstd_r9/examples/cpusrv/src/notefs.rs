//! The terminal's `cpunote` file system (Harvey cmd/cpu.c `notefs`): one
//! read-only file whose reads block until the terminal catches a note.
//! The `cpu` client mounts it before `/dev` in the namespace it exports, so
//! the session reads `/mnt/term/dev/cpunote` and posts each note to its
//! shell.  The last clunk of an open `cpunote` means the remote side is
//! done.

#![forbid(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use r9_9p::{DMDIR, Msg, Qid, Stat, read_message, write_message};

use crate::pump::Writer;

/// cpu.c's `ERRMAX`-sized note buffer.
pub const NOTE_MAX: usize = 128;
const MSIZE: u32 = 8192 + 24;
const QDIR: u64 = 0;
const QNOTE: u64 = 1;

fn qid(file: u64) -> Qid {
    if file == QDIR { Qid::new(Qid::QTDIR, 0, QDIR) } else { Qid::new(Qid::QTFILE, 0, QNOTE) }
}

#[derive(Default)]
struct State {
    notes: VecDeque<String>,
    reads: VecDeque<u16>,
    fids: HashMap<u32, (u64, bool)>,
    open_notes: usize,
}

/// One running note file system.
pub struct NoteFs {
    state: Mutex<State>,
    out: Mutex<Writer>,
    done: AtomicBool,
    user: String,
}

impl NoteFs {
    /// A note fs answering on `out`, its files owned by `user`.
    pub fn new(out: Writer, user: &str) -> Arc<NoteFs> {
        Arc::new(NoteFs {
            state: Mutex::new(State::default()),
            out: Mutex::new(out),
            done: AtomicBool::new(false),
            user: user.to_string(),
        })
    }

    /// Whether the remote side is done with its notes.
    pub fn done(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }

    /// Queue a note for the remote side.
    pub fn post(&self, note: &str) {
        let mut note = note.to_string();
        while note.len() >= NOTE_MAX {
            note.pop();
        }
        if let Ok(mut st) = self.state.lock() {
            st.notes.push_back(note);
        }
        self.kick();
    }

    fn reply(&self, msg: &Msg) {
        if let (Some(bytes), Ok(mut out)) = (msg.to_vec(), self.out.lock()) {
            let _ = write_message(&mut *out, &bytes);
        }
    }

    fn kick(&self) {
        loop {
            let pair = {
                let Ok(mut st) = self.state.lock() else { return };
                if st.notes.is_empty() || st.reads.is_empty() {
                    return;
                }
                (st.reads.pop_front().expect("read"), st.notes.pop_front().expect("note"))
            };
            self.reply(&Msg::Rread { tag: pair.0, data: pair.1.into_bytes() });
        }
    }

    fn stat(&self, file: u64) -> Stat {
        Stat {
            qid: qid(file),
            mode: if file == QDIR { DMDIR | 0o555 } else { 0o444 },
            name: if file == QDIR { b".".to_vec() } else { b"cpunote".to_vec() },
            uid: self.user.clone().into_bytes(),
            gid: self.user.clone().into_bytes(),
            muid: self.user.clone().into_bytes(),
            ..Stat::default()
        }
    }

    /// Serve requests from `conn` until it ends or the remote side is done.
    pub fn serve<R: Read>(self: &Arc<Self>, mut conn: R) {
        while !self.done() {
            let Ok(Some(bytes)) = read_message(&mut conn, MSIZE as usize) else { break };
            let Some((msg, _)) = Msg::decode(&bytes) else { break };
            if let Some(reply) = self.handle(msg) {
                self.reply(&reply);
            }
            self.kick();
        }
        self.done.store(true, Ordering::SeqCst);
    }

    /// One request; `None` when the reply waits for a note.
    pub fn handle(&self, msg: Msg) -> Option<Msg> {
        let err = |tag, e: &str| Some(Msg::Rerror { tag, ename: e.as_bytes().to_vec() });
        let Ok(mut st) = self.state.lock() else { return None };
        match msg {
            Msg::Tversion { tag, msize, .. } => {
                Some(Msg::Rversion { tag, msize: msize.min(MSIZE), version: b"9P2000".to_vec() })
            }
            Msg::Tauth { tag, .. } => err(tag, "authentication not required"),
            Msg::Tattach { tag, fid, .. } => {
                st.fids.insert(fid, (QDIR, false));
                Some(Msg::Rattach { tag, qid: qid(QDIR) })
            }
            Msg::Tflush { tag, oldtag } => {
                st.reads.retain(|t| *t != oldtag);
                Some(Msg::Rflush { tag })
            }
            Msg::Twalk { tag, fid, newfid, wname } => {
                let Some(&(mut file, _)) = st.fids.get(&fid) else {
                    return err(tag, "out of files");
                };
                let mut wqid = Vec::new();
                for name in &wname {
                    if file != QDIR {
                        return err(tag, "not a directory");
                    }
                    if name == b".." {
                        wqid.push(qid(QDIR));
                        continue;
                    }
                    if name != b"cpunote" {
                        if wqid.is_empty() {
                            return err(tag, "file does not exist");
                        }
                        break;
                    }
                    file = QNOTE;
                    wqid.push(qid(QNOTE));
                }
                if wqid.len() == wname.len() {
                    st.fids.insert(newfid, (file, false));
                }
                Some(Msg::Rwalk { tag, wqid })
            }
            Msg::Topen { tag, fid, mode } => {
                let Some(entry) = st.fids.get_mut(&fid) else { return err(tag, "out of files") };
                if mode & 3 != 0 {
                    return err(tag, "permission denied");
                }
                entry.1 = true;
                let file = entry.0;
                if file == QNOTE {
                    st.open_notes += 1;
                }
                Some(Msg::Ropen { tag, qid: qid(file), iounit: 0 })
            }
            Msg::Tread { tag, fid, offset, count } => {
                let Some(&(file, _)) = st.fids.get(&fid) else { return err(tag, "out of files") };
                if file == QNOTE {
                    st.reads.push_back(tag);
                    return None;
                }
                let mut data = if offset == 0 {
                    self.stat(QNOTE).to_vec().unwrap_or_default()
                } else {
                    Vec::new()
                };
                data.truncate(count as usize);
                Some(Msg::Rread { tag, data })
            }
            Msg::Tclunk { tag, fid } => {
                if let Some((file, open)) = st.fids.remove(&fid)
                    && open
                    && file == QNOTE
                {
                    st.open_notes -= 1;
                    if st.open_notes == 0 {
                        self.done.store(true, Ordering::SeqCst);
                    }
                }
                Some(Msg::Rclunk { tag })
            }
            Msg::Tstat { tag, fid } => {
                let Some(&(file, _)) = st.fids.get(&fid) else { return err(tag, "out of files") };
                Some(Msg::Rstat { tag, stat: self.stat(file).to_vec().unwrap_or_default() })
            }
            other => err(other.tag(), "permission denied"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    struct Chan(mpsc::Sender<Vec<u8>>);
    impl std::io::Write for Chan {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.send(buf.to_vec()).map_err(|_| std::io::ErrorKind::BrokenPipe)?;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn decode(bytes: Vec<u8>) -> Msg {
        Msg::decode(&bytes).expect("reply").0
    }

    #[test]
    fn a_read_waits_for_the_next_note() {
        let (tx, rx) = mpsc::channel();
        let fs = NoteFs::new(Box::new(Chan(tx)), "glenda");
        let ask = |m: Msg| fs.handle(m);
        assert!(matches!(
            ask(Msg::Tattach { tag: 1, fid: 1, afid: !0, uname: vec![], aname: vec![] }),
            Some(Msg::Rattach { .. })
        ));
        let walk = ask(Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"cpunote".to_vec()] });
        assert!(matches!(walk, Some(Msg::Rwalk { ref wqid, .. }) if wqid.len() == 1));
        assert!(matches!(ask(Msg::Topen { tag: 3, fid: 2, mode: 1 }), Some(Msg::Rerror { .. })));
        assert!(matches!(ask(Msg::Topen { tag: 3, fid: 2, mode: 0 }), Some(Msg::Ropen { .. })));
        assert!(ask(Msg::Tread { tag: 4, fid: 2, offset: 0, count: 128 }).is_none());
        fs.post("interrupt");
        assert_eq!(decode(rx.recv().unwrap()), Msg::Rread { tag: 4, data: b"interrupt".to_vec() });
        fs.post("hangup");
        assert!(ask(Msg::Tread { tag: 5, fid: 2, offset: 0, count: 128 }).is_none());
        fs.kick();
        assert_eq!(decode(rx.recv().unwrap()), Msg::Rread { tag: 5, data: b"hangup".to_vec() });
        assert!(!fs.done());
        assert!(matches!(ask(Msg::Tclunk { tag: 6, fid: 2 }), Some(Msg::Rclunk { .. })));
        assert!(fs.done(), "the last cpunote clunk ends the note service");
    }

    #[test]
    fn other_names_and_writes_are_refused() {
        let (tx, _rx) = mpsc::channel();
        let fs = NoteFs::new(Box::new(Chan(tx)), "glenda");
        fs.handle(Msg::Tattach { tag: 1, fid: 1, afid: !0, uname: vec![], aname: vec![] });
        let walk =
            fs.handle(Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"cons".to_vec()] });
        assert_eq!(walk, Some(Msg::Rerror { tag: 2, ename: b"file does not exist".to_vec() }));
        let write = fs.handle(Msg::Twrite { tag: 3, fid: 1, offset: 0, data: vec![1] });
        assert_eq!(write, Some(Msg::Rerror { tag: 3, ename: b"permission denied".to_vec() }));
        let flushed = fs.handle(Msg::Tflush { tag: 4, oldtag: 9 });
        assert_eq!(flushed, Some(Msg::Rflush { tag: 4 }));
    }
}
