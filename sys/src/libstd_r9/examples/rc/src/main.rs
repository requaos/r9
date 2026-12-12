//! The r9 shell: `rc`'s process boundary over `std::fs`, `std::os::r9` and
//! `CommandExt::exec`.
//!
//! The core (`lib.rs`, `interp.rs`) owns the language — the parser, the
//! words, the redirection stack and the process shapes as [`Child`]
//! descriptions.  This file owns the process, and it is small on purpose:
//!
//! - files through `std::fs`: `file`'s `File` wrappers are
//!   `ManuallyDrop`, so a descriptor the shell holds stays open as it
//!   should (the shell's table is the kernel's);
//! - a child through `std::os::r9::fork`, never `Command::spawn`
//!   (Pitfall 2: the std's spawn closes descriptors 3..32 and forks with
//!   `RFNOTEG`, both of which a shell cannot have);
//! - an exec through `CommandExt::exec`, which never sweeps or re-groups;
//! - a wait through `std::os::r9::wait` — every child is this program's
//!   fork, so `await(2)` answers it and no `Child` waiter is in the way
//!   (Pitfall 17);
//! - the variables of `/env` as raw files, never `std::env`'s variables
//!   (Pitfall 3: the std's environment turns a NUL list into one
//!   space-joined word); and
//! - the command stream one byte at a time through `read(2)`, never a
//!   buffered reader (Pitfall 4: a buffer reads past the command the
//!   parser has not seen, and a later open of `#d/0` begins where the
//!   kernel stands).
//!
//! `dup(2)` to a chosen descriptor is not a public std seam.  The donor's
//! `doredir` needs it (`rc: can't dup F to T` is its fatal), so the shell
//! takes the kernel's own dup device, `#d/N`: opening it gives a second
//! descriptor on N's channel — the same open file — at the lowest free
//! number, and opening repeatedly until the number asked for falls out
//! fills every free slot below it, which are then closed again.  It is
//! the kernel's dup, not a lookalike.
//!
//! `fd2path(2)` is no public seam either; `fd2path` answers `Unsupported`
//! here and 11-11's `Isatty` records the gap (the interactive prompt is
//! not a gate, and no non-interactive script asks).

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::mem::ManuallyDrop;
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::os::r9::fs::{MetadataExt, OpenOptionsExt};
use std::os::r9::note::{self, Action};
use std::os::r9::process::CommandExt;
use std::path::Path;
use std::process::{self, Command};
use std::sync::OnceLock;

use rc::ast::Ast;
use rc::interp::{Hooks, Interp, State};
use rc::sys::{Child, Fd, NoteAction, OpenMode, Stat, Sys};
use rc::word::{Env, Vars};

/// A name as the kernel takes it: r9's `OsStr` is the bytes the kernel
/// gave (`as_encoded_bytes` is its inverse, and the std's own `/env` and
/// args make the same assumption).
fn name(bytes: &[u8]) -> &Path {
    // SAFETY: the bytes are an rc word or a `/env` value — the kernel's
    // own bytes, round-tripped through `as_encoded_bytes` where they came
    // from it; no encoding is invented here.
    Path::new(unsafe { OsStr::from_encoded_bytes_unchecked(bytes) })
}

fn os_str(bytes: &[u8]) -> &OsStr {
    // SAFETY: as `name`.
    unsafe { OsStr::from_encoded_bytes_unchecked(bytes) }
}

/// A descriptor as a `File` that is never dropped — the shell's table is
/// the kernel's, and the `File` is only the std's way to read and write it.
fn file(fd: Fd) -> ManuallyDrop<File> {
    // SAFETY: `fd` is this process's descriptor; the `File` is wrapped in
    // `ManuallyDrop`, so the descriptor is not closed when it goes.
    ManuallyDrop::new(unsafe { File::from_raw_fd(fd.0 as i32) })
}

/// The process.  Stateless: the descriptors, the variables and the frames
/// are the process's own.
struct R9Sys;

impl Sys for R9Sys {
    fn open(&mut self, name_: &[u8], mode: OpenMode) -> io::Result<Fd> {
        let mut options = OpenOptions::new();
        match mode {
            OpenMode::Read => {
                options.read(true);
            }
            OpenMode::Write => {
                options.write(true);
            }
            OpenMode::ReadWrite => {
                options.read(true).write(true);
            }
        }
        let opened = options.open(name(name_))?;
        Ok(Fd(opened.into_raw_fd() as u32))
    }

    fn create(&mut self, name_: &[u8], _mode: OpenMode, perm: u32) -> io::Result<Fd> {
        let created = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(perm)
            .open(name(name_))?;
        Ok(Fd(created.into_raw_fd() as u32))
    }

    fn close(&mut self, fd: Fd) -> io::Result<()> {
        // SAFETY: `fd` is a descriptor of this process; dropping the
        // `File` closes it, and the donor's close ignores a failure.
        drop(unsafe { File::from_raw_fd(fd.0 as i32) });
        Ok(())
    }

    fn read(&mut self, fd: Fd, buf: &mut [u8]) -> io::Result<usize> {
        file(fd).read(buf)
    }

    fn write(&mut self, fd: Fd, buf: &[u8]) -> io::Result<usize> {
        file(fd).write(buf)
    }

    fn seek(&mut self, fd: Fd, off: i64, base: u32) -> io::Result<u64> {
        let from = match base {
            0 => SeekFrom::Start(off as u64),
            1 => SeekFrom::Current(off),
            _ => SeekFrom::End(off),
        };
        file(fd).seek(from)
    }

    fn dup(&mut self, old: Fd, new: i32) -> io::Result<Fd> {
        if new < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a negative descriptor"));
        }
        let target = Fd(new as u32);
        if old == target {
            // The donor's `Dup(n, n)` succeeds and changes nothing.
            return Ok(target);
        }
        let _ = self.close(target);
        let mut device = b"#d/".to_vec();
        device.extend_from_slice(old.0.to_string().as_bytes());
        // Opening `#d/old` dups the channel at the lowest free number; the
        // run of temporaries fills every free slot below the target, so
        // the open that lands on it is the dup asked for.
        let mut temporaries = Vec::new();
        loop {
            let fd = self.open(&device, OpenMode::Read)?;
            if fd.0 == target.0 {
                break;
            }
            if fd.0 > target.0 {
                let _ = self.close(fd);
                for temporary in temporaries {
                    let _ = self.close(temporary);
                }
                return Err(io::Error::other("#d: the dup device skipped the target"));
            }
            temporaries.push(fd);
        }
        for temporary in temporaries {
            let _ = self.close(temporary);
        }
        Ok(target)
    }

    fn pipe(&mut self) -> io::Result<(Fd, Fd)> {
        let (reader, writer) = io::pipe()?;
        let reader: OwnedFd = reader.into();
        let writer: OwnedFd = writer.into();
        Ok((Fd(reader.into_raw_fd() as u32), Fd(writer.into_raw_fd() as u32)))
    }

    fn remove(&mut self, name_: &[u8]) -> io::Result<()> {
        std::fs::remove_file(name(name_))
    }

    fn chdir(&mut self, name_: &[u8]) -> io::Result<()> {
        std::env::set_current_dir(name(name_))
    }

    fn fork(&mut self, child: Child, run: impl FnOnce(&mut Self, Child)) -> io::Result<u32> {
        // SAFETY: this process has one thread — the crate starts none — so
        // the child's copy holds no lock that a vanished thread held, and
        // the interpreter's variables and frames are as consistent in the
        // copy as here.  The child runs the core's `Child`: a `Run` body
        // is interpreted there, an `Exec` applies its frames and execs.
        unsafe {
            std::os::r9::fork(move || {
                let mut shell = R9Sys;
                run(&mut shell, child);
                std::os::r9::exit(b"rc: the child returned")
            })
        }
    }

    fn exec(&mut self, path: &[u8], argv: &[Vec<u8>]) -> io::Error {
        let mut command = Command::new(os_str(path));
        for arg in argv.iter().skip(1) {
            command.arg(os_str(arg));
        }
        command.exec()
    }

    fn wait(&mut self) -> io::Result<Option<(u32, Vec<u8>)>> {
        Ok(std::os::r9::wait()?.map(|message| (message.pid(), message.message().to_vec())))
    }

    fn rfork_self(&mut self, flags: u32) -> io::Result<()> {
        std::os::r9::rfork_self(rfork(flags))
    }

    fn getpid(&mut self) -> u32 {
        process::id()
    }

    fn fd2path(&mut self, _fd: Fd) -> io::Result<Vec<u8>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "no fd2path seam"))
    }

    fn env_list(&mut self) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(Path::new("/env"))? {
            let entry = entry?;
            let field = entry.file_name().as_encoded_bytes().to_vec();
            if let Ok(value) = std::fs::read(entry.path()) {
                out.push((field, value));
            }
        }
        Ok(out)
    }

    fn env_get(&mut self, name_: &[u8]) -> io::Result<Option<Vec<u8>>> {
        match std::fs::read(name(&env_path(name_))) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn env_set(&mut self, name_: &[u8], value: &[u8]) -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(name(&env_path(name_)))?;
        file.write_all(value)
    }

    fn env_remove(&mut self, name_: &[u8]) -> io::Result<()> {
        match std::fs::remove_file(name(&env_path(name_))) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn stat(&mut self, name_: &[u8]) -> io::Result<Stat> {
        let metadata = std::fs::metadata(name(name_))?;
        Ok(Stat { mode: metadata.mode() })
    }

    fn read_dir(&mut self, name_: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(name(name_))? {
            entries.push(entry?.file_name().as_encoded_bytes().to_vec());
        }
        Ok(entries)
    }

    fn on_note(&mut self, handler: fn(&[u8]) -> NoteAction) -> io::Result<()> {
        let _ = NOTE_HANDLER.set(handler);
        note::on_note(note_adapter)
    }

    fn exits(&mut self, status: &[u8]) -> ! {
        std::os::r9::exit(status)
    }

    fn errstr(&mut self) -> Vec<u8> {
        io::Error::last_os_error().to_string().into_bytes()
    }
}

/// `Rfork` bits from `sys.rs`'s numbers (`RFNOTEG` today): the core names
/// the flag, the shell maps it.
fn rfork(flags: u32) -> std::os::r9::Rfork {
    let mut word = std::os::r9::Rfork::default();
    if flags & rc::sys::RFNOTEG != 0 {
        word = word.union(std::os::r9::Rfork::RFNOTEG);
    }
    word
}

/// The core's note handler, held for the std's one-handler seam.
static NOTE_HANDLER: OnceLock<fn(&[u8]) -> NoteAction> = OnceLock::new();

fn note_adapter(note: &[u8]) -> Action {
    match NOTE_HANDLER.get().copied().map(|handler| handler(note)) {
        Some(NoteAction::Continue) => Action::Continue,
        _ => Action::Default,
    }
}

fn env_path(name_: &[u8]) -> Vec<u8> {
    let mut path = b"/env/".to_vec();
    path.extend_from_slice(name_);
    path
}

/// The variables of this shell: an in-memory store while it runs.
/// 11-11's `env.rs` replaces it with the raw `/env` store (`Vinit`,
/// `addenv`); this one keeps the shell's variables and functions in the
/// process, which the fork copies for a child and `Updenv` will write out
/// before an exec.
#[derive(Default)]
struct Store {
    vars: BTreeMap<Vec<u8>, Vec<Vec<u8>>>,
    functions: BTreeMap<Vec<u8>, Ast>,
}

impl Store {
    fn new() -> Self {
        Self::default()
    }
}

impl Env for Store {
    fn get(&self, name: &[u8]) -> Vec<Vec<u8>> {
        self.vars.get(name).cloned().unwrap_or_default()
    }

    fn get_n(&self, n: usize) -> Vec<Vec<u8>> {
        if n == 0 {
            return self.get(b"*");
        }
        self.get(b"*").get(n - 1).cloned().into_iter().collect()
    }

    fn count(&self) -> usize {
        self.get(b"*").len()
    }
}

impl Vars for Store {
    fn set(&mut self, name: &[u8], words: Vec<Vec<u8>>) {
        self.vars.insert(name.to_vec(), words);
    }

    fn set_n(&mut self, n: usize, words: Vec<Vec<u8>>) {
        let mut star = self.get(b"*");
        if n == 0 {
            star = words;
        } else {
            while star.len() < n {
                star.push(Vec::new());
            }
            star[n - 1] = words.into_iter().next().unwrap_or_default();
        }
        self.vars.insert(b"*".to_vec(), star);
    }

    fn unset(&mut self, name: &[u8]) {
        self.vars.remove(name);
    }

    fn function(&self, name: &[u8]) -> Option<&Ast> {
        self.functions.get(name)
    }

    fn define_function(&mut self, name: &[u8], body: Option<Ast>) {
        match body {
            Some(body) => {
                self.functions.insert(name.to_vec(), body);
            }
            None => {
                self.functions.remove(name);
            }
        }
    }
}

/// The command stream, one byte per `read(2)` (Pitfall 4).
fn read_stream(sys: &mut R9Sys, fd: Fd) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match sys.read(fd, &mut byte) {
            Ok(0) => return Ok(bytes),
            Ok(_) => bytes.push(byte[0]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

/// The donor's `-c SCRIPT` is a text `eval` reads, which ends in a
/// newline (`execeval`, `simple.c:325-340`).
fn script_bytes(script: &[u8]) -> Vec<u8> {
    let mut bytes = script.to_vec();
    if bytes.last() != Some(&b'\n') {
        bytes.push(b'\n');
    }
    bytes
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mut script: Option<Vec<u8>> = None;
    let mut operand: Option<Vec<u8>> = None;
    let mut star: Vec<Vec<u8>> = Vec::new();
    let mut interactive = false;
    let mut at = 0usize;
    while at < args.len() {
        let arg = args[at].as_encoded_bytes().to_vec();
        match arg.as_slice() {
            b"-c" => {
                at += 1;
                script =
                    Some(args.get(at).map(|s| s.as_encoded_bytes().to_vec()).unwrap_or_default());
            }
            b"-i" => interactive = true,
            _ => {
                operand = Some(arg);
                for rest in &args[at + 1..] {
                    star.push(rest.as_encoded_bytes().to_vec());
                }
                break;
            }
        }
        at += 1;
    }

    let mut sys = R9Sys;
    let mut state = State::new(Store::new());
    state.mypid = process::id();
    state.flags.i = interactive;
    state.iflag = interactive;
    state.vars.set(b"pid", vec![state.mypid.to_string().into_bytes()]);
    if state.vars.get(b"path").is_empty() {
        // `rcmain`'s default; 11-11's startup owns it.
        state.vars.set(b"path", vec![b".".to_vec(), b"/bin".to_vec()]);
    }
    if state.vars.get(b"ifs").is_empty() {
        state.vars.set(b"ifs", vec![b" \t\n".to_vec()]);
    }
    state.vars.set_n(0, star);
    let hooks = Hooks::default();

    let mut interp = Interp::new(&mut sys, &mut state, &hooks);
    let bytes = match script {
        Some(script) => script_bytes(&script),
        None => {
            let fd = match operand {
                Some(ref path) => match interp.sys().open(path, OpenMode::Read) {
                    Ok(fd) => fd,
                    Err(error) => {
                        let mut line = path.clone();
                        line.extend_from_slice(b": can't open: ");
                        line.extend_from_slice(error.to_string().as_bytes());
                        line.push(b'\n');
                        let _ = interp.sys().write(Fd(2), &line);
                        interp.exit();
                    }
                },
                None => Fd(0),
            };
            match read_stream(interp.sys(), fd) {
                Ok(bytes) => bytes,
                Err(error) => {
                    let mut line = b"rc: read: ".to_vec();
                    line.extend_from_slice(error.to_string().as_bytes());
                    line.push(b'\n');
                    let _ = interp.sys().write(Fd(2), &line);
                    interp.exit();
                }
            }
        }
    };
    let lines = match rc::parse::parse_bytes(&script_bytes(&bytes)) {
        Ok(lines) => lines,
        Err(error) => {
            let text = error.text(operand.as_deref(), interactive);
            let _ = interp.sys().write(Fd(2), &text);
            interp.exit();
        }
    };
    interp.run(&lines);
}
