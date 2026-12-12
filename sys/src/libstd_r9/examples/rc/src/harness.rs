//! The 11-11 pins' process: a recorder that forks nothing, opens what a
//! test asks for, and keeps `/env` as a map.  The modules under test are
//! the real ones — `builtins::dispatch`, `env::updenv`, `trap::dotrap` —
//! so a pin reads the shell's own composition.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use crate::ast::Ast;
use crate::builtins;
use crate::env::{self, EnvStore};
use crate::interp::{Flags, Hooks, Interp, State};
use crate::sys::{Child, Exit, Fd, NoteAction, OpenMode, Stat, Sys};
use crate::trap;
use crate::word::{Env, Vars};

/// What the mock process saw, in call order where order matters.
#[derive(Default)]
pub struct Log {
    /// One entry per call that a pin checks the order of.
    pub timeline: Vec<&'static str>,
    pub writes: Vec<(Fd, Vec<u8>)>,
    pub opens: Vec<(Vec<u8>, OpenMode)>,
    pub creates: Vec<(Vec<u8>, u32)>,
    pub closes: Vec<Fd>,
    /// Bytes a descriptor answers, drained one read at a time.
    pub reads: BTreeMap<u32, Vec<u8>>,
    /// Files `open` answers with: the name and its bytes.
    pub files: BTreeMap<Vec<u8>, Vec<u8>>,
    /// How many reads still fail `Interrupted`.
    pub read_interrupts: usize,
    pub chdirs: Vec<Vec<u8>>,
    pub removes: Vec<Vec<u8>>,
    /// For each remove, how many forks the log had seen: a here file's
    /// unlink is after its command's fork (the frame's pop).
    pub forks_at_remove: Vec<usize>,
    pub forks: Vec<Child>,
    pub execs: Vec<(Vec<u8>, Vec<Vec<u8>>)>,
    pub waits: VecDeque<(u32, Vec<u8>)>,
    pub rforks: Vec<u32>,
    pub fail_rfork: bool,
    pub stat: BTreeMap<Vec<u8>, Stat>,
    pub dirs: BTreeMap<Vec<u8>, Vec<Vec<u8>>>,
    pub env: BTreeMap<Vec<u8>, Vec<u8>>,
    pub exits: Vec<Vec<u8>>,
    pub next_fd: u32,
    pub next_pid: u32,
    pub errstr: Vec<u8>,
    pub exec_reasons: VecDeque<String>,
    pub fd2path: BTreeMap<u32, Vec<u8>>,
    pub fd2path_unsupported: bool,
    pub terminal: bool,
    pub wdir_open: bool,
    pub provided_note: Option<fn(&[u8]) -> NoteAction>,
}

impl Log {
    fn new() -> Self {
        Self { next_fd: 3, next_pid: 1, ..Self::default() }
    }

    /// Everything written to fd 2.
    pub fn stderr(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (fd, bytes) in &self.writes {
            if *fd == crate::sys::STDERR {
                out.extend_from_slice(bytes);
            }
        }
        out
    }

    /// Everything written to fd 1.
    pub fn stdout(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (fd, bytes) in &self.writes {
            if *fd == crate::sys::STDOUT {
                out.extend_from_slice(bytes);
            }
        }
        out
    }
}

pub struct Mock {
    pub log: Rc<RefCell<Log>>,
}

impl Sys for Mock {
    fn open(&mut self, name: &[u8], mode: OpenMode) -> io::Result<Fd> {
        let mut log = self.log.borrow_mut();
        log.opens.push((name.to_vec(), mode));
        if name == b"/dev/wdir" && !log.wdir_open {
            log.errstr = b"file does not exist".to_vec();
            return Err(io::Error::new(io::ErrorKind::NotFound, "file does not exist"));
        }
        if let Some(bytes) = log.files.get(name).cloned() {
            let fd = log.next_fd;
            log.next_fd += 1;
            log.reads.insert(fd, bytes);
            return Ok(Fd(fd));
        }
        if name == b"/nope" {
            log.errstr = b"file does not exist".to_vec();
            return Err(io::Error::other("file does not exist"));
        }
        let fd = log.next_fd;
        log.next_fd += 1;
        Ok(Fd(fd))
    }

    fn create(&mut self, name: &[u8], _mode: OpenMode, perm: u32) -> io::Result<Fd> {
        let mut log = self.log.borrow_mut();
        log.creates.push((name.to_vec(), perm));
        let fd = log.next_fd;
        log.next_fd += 1;
        Ok(Fd(fd))
    }

    fn close(&mut self, fd: Fd) -> io::Result<()> {
        self.log.borrow_mut().closes.push(fd);
        Ok(())
    }

    fn read(&mut self, fd: Fd, buf: &mut [u8]) -> io::Result<usize> {
        let mut log = self.log.borrow_mut();
        if log.read_interrupts > 0 {
            log.read_interrupts -= 1;
            return Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted"));
        }
        let mut bytes = log.reads.remove(&fd.0).unwrap_or_default();
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        bytes.drain(..n);
        log.reads.insert(fd.0, bytes);
        Ok(n)
    }

    fn write(&mut self, fd: Fd, buf: &[u8]) -> io::Result<usize> {
        self.log.borrow_mut().writes.push((fd, buf.to_vec()));
        Ok(buf.len())
    }

    fn seek(&mut self, fd: Fd, _off: i64, _base: u32) -> io::Result<u64> {
        let mut log = self.log.borrow_mut();
        log.timeline.push("seek");
        let _ = fd;
        Ok(0)
    }

    fn dup(&mut self, _old: Fd, new: i32) -> io::Result<Fd> {
        self.log.borrow_mut().timeline.push("dup");
        Ok(Fd(new as u32))
    }

    fn pipe(&mut self) -> io::Result<(Fd, Fd)> {
        let mut log = self.log.borrow_mut();
        let read = Fd(log.next_fd);
        let write = Fd(log.next_fd + 1);
        log.next_fd += 2;
        Ok((read, write))
    }

    fn remove(&mut self, name: &[u8]) -> io::Result<()> {
        let mut log = self.log.borrow_mut();
        let forks = log.forks.len();
        log.forks_at_remove.push(forks);
        log.removes.push(name.to_vec());
        Ok(())
    }

    fn chdir(&mut self, name: &[u8]) -> io::Result<()> {
        let mut log = self.log.borrow_mut();
        log.chdirs.push(name.to_vec());
        if name == b"/nope" || name == b"/a/x" {
            log.errstr = b"file does not exist".to_vec();
            return Err(io::Error::other("file does not exist"));
        }
        Ok(())
    }

    fn fork(&mut self, child: Child, _run: impl FnOnce(&mut Self, Child)) -> io::Result<u32> {
        let mut log = self.log.borrow_mut();
        log.timeline.push("fork");
        log.forks.push(child);
        let pid = log.next_pid;
        log.next_pid += 1;
        Ok(pid)
    }

    fn exec(&mut self, path: &[u8], argv: &[Vec<u8>]) -> io::Error {
        let mut log = self.log.borrow_mut();
        log.timeline.push("exec");
        log.execs.push((path.to_vec(), argv.to_vec()));
        let reason = log.exec_reasons.pop_front().unwrap_or_else(|| "file does not exist".into());
        log.errstr = reason.clone().into_bytes();
        io::Error::other(reason)
    }

    fn wait(&mut self) -> io::Result<Option<(u32, Vec<u8>)>> {
        let mut log = self.log.borrow_mut();
        Ok(log.waits.pop_front())
    }

    fn rfork_self(&mut self, flags: u32) -> io::Result<()> {
        let mut log = self.log.borrow_mut();
        if log.fail_rfork {
            log.errstr = b"rfork: unsupported flags".to_vec();
            return Err(io::Error::other("rfork: unsupported flags"));
        }
        log.rforks.push(flags);
        Ok(())
    }

    fn getpid(&mut self) -> u32 {
        1000
    }

    fn fd2path(&mut self, fd: Fd) -> io::Result<Vec<u8>> {
        let log = self.log.borrow();
        if log.fd2path_unsupported {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "no fd2path seam"));
        }
        Ok(log.fd2path.get(&fd.0).cloned().unwrap_or_else(|| format!("/fd/{}", fd.0).into_bytes()))
    }

    fn is_terminal(&mut self, _fd: Fd) -> bool {
        self.log.borrow().terminal
    }

    fn env_list(&mut self) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        Ok(self.log.borrow().env.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    }

    fn env_get(&mut self, name: &[u8]) -> io::Result<Option<Vec<u8>>> {
        Ok(self.log.borrow().env.get(name).cloned())
    }

    fn env_set(&mut self, name: &[u8], value: &[u8]) -> io::Result<()> {
        let mut log = self.log.borrow_mut();
        log.timeline.push("env_set");
        log.env.insert(name.to_vec(), value.to_vec());
        Ok(())
    }

    fn env_remove(&mut self, name: &[u8]) -> io::Result<()> {
        let mut log = self.log.borrow_mut();
        log.timeline.push("env_remove");
        log.env.remove(name);
        Ok(())
    }

    fn stat(&mut self, name: &[u8]) -> io::Result<Stat> {
        self.log.borrow().stat.get(name).copied().ok_or_else(|| io::Error::other("no file"))
    }

    fn read_dir(&mut self, name: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        Ok(self.log.borrow().dirs.get(name).cloned().unwrap_or_default())
    }

    fn on_note(&mut self, handler: fn(&[u8]) -> NoteAction) -> io::Result<()> {
        self.log.borrow_mut().provided_note = Some(handler);
        Ok(())
    }

    fn exits(&mut self, status: &[u8]) -> ! {
        self.log.borrow_mut().exits.push(status.to_vec());
        std::panic::panic_any(Exit::raised(status))
    }

    fn errstr(&mut self) -> Vec<u8> {
        self.log.borrow().errstr.clone()
    }
}

/// What a run left.
pub struct Run {
    pub log: Rc<RefCell<Log>>,
    pub store: EnvStore,
    pub exit: Option<Vec<u8>>,
}

impl Run {
    pub fn log(&self) -> std::cell::Ref<'_, Log> {
        self.log.borrow()
    }

    pub fn status(&self) -> Vec<u8> {
        self.store.get(b"status").into_iter().next().unwrap_or_default()
    }

    pub fn stderr(&self) -> Vec<u8> {
        self.log.borrow().stderr()
    }

    pub fn stdout(&self) -> Vec<u8> {
        self.log.borrow().stdout()
    }

    /// Every external command forked, in order.
    pub fn argv(&self) -> Vec<Vec<Vec<u8>>> {
        self.log
            .borrow()
            .forks
            .iter()
            .filter_map(|child| match child {
                Child::Exec { argv, .. } => Some(argv.clone()),
                Child::Run { .. } => None,
            })
            .collect()
    }
}

/// The lines a script parses to.
pub fn parse(script: &str) -> Vec<Vec<Ast>> {
    let mut bytes = script.as_bytes().to_vec();
    if bytes.last() != Some(&b'\n') {
        bytes.push(b'\n');
    }
    crate::parse::parse_bytes(&bytes).expect("the script parses")
}

pub fn store_default() -> EnvStore {
    let mut store = EnvStore::new();
    store.set(b"path", vec![b"/bin".to_vec()]);
    store.set(b"ifs", vec![b" \t\n".to_vec()]);
    store
}

/// The hooks a run installs: the builtin table and `Updenv`.  `dotrap`
/// is the trap pins' own (`run_trap`), so a test that never sets a note
/// never reads the handler's statics.
fn hooks() -> Hooks<Mock, EnvStore> {
    Hooks::default()
        .with_builtin(builtins::dispatch::<Mock, EnvStore>)
        .with_updenv(env::updenv::<Mock>)
}

fn hooks_with_trap() -> Hooks<Mock, EnvStore> {
    hooks().with_dotrap(trap::dotrap::<Mock, EnvStore>)
}

/// The trap pins' one lock: the handler's statics are shared by the test
/// process, and `run` here is the only consumer while it is held.
static TRAP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Run `body` with the trap statics zeroed and the trap lock held.
pub fn with_trap<R>(body: impl FnOnce() -> R) -> R {
    let _guard = TRAP_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    trap::reset();
    body()
}

/// Run `script` with `notes` pending before its first statement, through
/// the real `dotrap` hook; the exit is caught.
pub fn run_trap(script: &str, flags: Flags, notes: &[&[u8]]) -> Run {
    run_trap_with(script, flags, notes, |_, _| {})
}

/// As [`run_trap`], with the store prepared first.
pub fn run_trap_with(
    script: &str,
    flags: Flags,
    notes: &[&[u8]],
    setup: impl FnOnce(&mut Log, &mut EnvStore),
) -> Run {
    let _guard = TRAP_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    trap::reset();
    for note in notes {
        trap::note_handler(note);
    }
    run_inner(script, flags, setup, false, hooks_with_trap())
}

/// Run `script`'s lines without the final exit; the caller reads the store.
pub fn run_with(script: &str, flags: Flags, setup: impl FnOnce(&mut Log, &mut EnvStore)) -> Run {
    run_inner(script, flags, setup, false, hooks())
}

/// Run `script` and then `Xexit`, so the exit and `Updenv` paths run.
pub fn run_to_exit(script: &str, flags: Flags, setup: impl FnOnce(&mut Log, &mut EnvStore)) -> Run {
    run_inner(script, flags, setup, true, hooks())
}

fn run_inner(
    script: &str,
    flags: Flags,
    setup: impl FnOnce(&mut Log, &mut EnvStore),
    to_exit: bool,
    hooks: Hooks<Mock, EnvStore>,
) -> Run {
    let log = Rc::new(RefCell::new(Log::new()));
    let mut store = store_default();
    {
        let mut borrowed = log.borrow_mut();
        setup(&mut borrowed, &mut store);
    }
    let lines = parse(script);
    let mut sys = Mock { log: log.clone() };
    let mut state = State::new(store);
    state.flags = flags;
    state.iflag = flags.i;
    state.mypid = 1000;
    let caught = catch_unwind(AssertUnwindSafe(|| {
        let mut interp = Interp::new(&mut sys, &mut state, &hooks);
        if to_exit { interp.run(&lines) } else { interp.run_lines(&lines) }
    }));
    let exit =
        caught.err().and_then(|payload| payload.downcast::<Exit>().ok().map(|e| e.status.clone()));
    Run { log, store: state.vars, exit }
}

/// A bare run with the shell's defaults.
pub fn run(script: &str) -> Run {
    run_with(script, Flags::default(), |_, _| {})
}

/// Run `body` over a live interpreter, for the pins that drive it
/// directly (startup's interactive loop, `dotrap`).
pub fn session<R>(
    flags: Flags,
    setup: impl FnOnce(&mut Log, &mut EnvStore),
    body: impl FnOnce(&mut Interp<'_, Mock, EnvStore>) -> R,
) -> (R, Rc<RefCell<Log>>, EnvStore) {
    let log = Rc::new(RefCell::new(Log::new()));
    let mut_store = store_default();
    let mut_store = {
        let mut borrowed = log.borrow_mut();
        let mut store = mut_store;
        setup(&mut borrowed, &mut store);
        store
    };
    let mut sys = Mock { log: log.clone() };
    let mut state = State::new(mut_store);
    state.flags = flags;
    state.iflag = flags.i;
    state.mypid = 1000;
    let hooks = hooks();
    let result = {
        let mut interp = Interp::new(&mut sys, &mut state, &hooks);
        body(&mut interp)
    };
    (result, log, state.vars)
}
