//! `std::sys::process` for r9: a child is a fork and an exec.
//!
//! # How a child is made
//!
//! `spawn` builds everything the child will need while it is still the
//! parent — the paths, the environment it is to write, the image with its
//! argv, its streams' descriptors — then forks (`rt::fork_child`).  The
//! child, between the fork and the exec, touches no lock and no heap: it
//! dup's its streams onto 0, 1 and 2, closes every other descriptor it was
//! born to, sets its directory, writes its environment, and execs
//! (`rt::Exec`).  That is the unix backend's discipline, and on r9 it is
//! sharper: a fork copies the address space page for page, so a lock
//! another thread held at the fork is a lock nobody holds in the child.
//!
//! The child is forked under `RFPROC|RFFDG|RFNAMEG|RFENVG|RFNOTEG|RFREND`
//! (`port/src/rfork.rs`): a copy of the descriptor table (what it dup's
//! onto its streams is its own doing), of the name space (its directory is
//! its own) and of the environment group (the variables it writes are its
//! own — a Rust child never alters its parent's environment or name
//! space), and a note group and a rendezvous group of its own.
//!
//! # Whether the exec took
//!
//! The parent learns it through a pipe: one end opened again through the
//! dup device with OCEXEC — `open("#d/N", OWRITE|OCEXEC)` gives a copy of
//! descriptor N that `exec(2)` closes (`x86_64/src/exec.rs`:
//! `close_on_exec_fds`; the donor's libthread `procexec` reads the same end
//! of file).  The child writes one byte naming the step that failed and
//! the kernel's `errstr` to it; end of file there is an exec that took.
//! The sweep is early in the kernel's exec, and what is left of it cannot
//! fail but by killing the child — a child `spawn` answered for all the
//! same, whose status then says so.
//!
//! # Who waits
//!
//! `await(2)` hands a record to the process that forked, and on r9 every
//! `std::thread` is a process of its own (`sys::thread`): only the thread
//! that forked a child can await it, and a `Child` is waited from any
//! thread the program likes.  So each child is forked by a thread of its
//! own, made for it: it reads the exec's status, awaits its one child, and
//! puts the status where the `Child` finds it — a slot the two share.  A
//! `Child` dropped unwrapped loses nothing either: its waiter takes the
//! record all the same, and no exited child stays in the kernel's table
//! for a record nobody came for.
//!
//! # What a status is
//!
//! A Rust process spells its code in its exit message: the
//! message is the status — empty the code 0, its decimal the code, and
//! anything else a message that is no code (`waitmsg`).  The status is
//! `Copy` as `std::process::ExitStatus` is, so a message that is no code
//! is kept once and by address.
//!
//! # Descriptors
//!
//! A child keeps 0, 1 and 2 and nothing else: every other descriptor the
//! parent had is closed before the exec.  Plan 9's fork and exec hand a
//! child every descriptor its parent has, and one pipe's end living on in
//! a sibling would hold that pipe open for ever — `no_sibling_pipe_leak`
//! in `proctest`.
//!
//! # A kill
//!
//! `Child::kill` writes the note `kill` to the child's `/proc/<pid>/note`
//! (`port/src/devproc.rs`), and a note is delivered when the child next
//! returns to ring 3: a sleeping child wakes for it and ends with `kill`
//! as its exit message.  Nothing makes a child proof against catching the
//! note, as nothing does on Plan 9.
//!
//! The kernel resets notes before the close-on-exec sweep on both
//! architectures. Closing the spawn pipe releases the parent, so a later
//! reset could discard a kill posted as soon as `spawn` returns.

#![forbid(unsafe_code)]

mod waitmsg;

use super::env::{CommandEnv, CommandEnvs};
use crate::boxed::Box;
pub use crate::ffi::OsString as EnvKey;
use crate::ffi::{OsStr, OsString};
use crate::num::NonZero;
use crate::path::Path;
use crate::process::StdioPipes;
use crate::string::String;
use crate::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use crate::sys::env;
use crate::sys::fs::File;
use crate::sys::pal::rt::{self, Exec};
use crate::sys::pal::{cvt, raw};
use crate::sys::pipe::{self, Pipe};
use crate::sys::r9err;
use crate::{fmt, io, thread};

/// A child's stream as the parent holds it: one end of a pipe.
pub type ChildPipe = crate::sys::pipe::Pipe;

/// The steps a child takes before its exec, named by a byte in its report.
const STDIO: u8 = b's';
const DIRECTORY: u8 = b'c';
const ENVIRONMENT: u8 = b'e';
const EXEC: u8 = b'x';

/// A step's name, as its report says it.
fn step_name(step: u8) -> &'static str {
    match step {
        STDIO => "stdio",
        DIRECTORY => "directory",
        ENVIRONMENT => "environment",
        _ => "exec",
    }
}

/// What to do with a standard I/O stream for a child process when passed
/// to the `stdin`, `stdout`, and `stderr` methods of `Command`.
pub enum Stdio {
    /// The child inherits the parent's stream.
    Inherit,
    /// This stream is ignored: the child reads or writes `/dev/null`.
    Null,
    /// A new pipe should be arranged to connect the parent and child
    /// processes.
    MakePipe,
    /// A file the command holds: the child's stream is its descriptor.
    File(File),
    /// The parent's own stream: `io::Stdout` (1) or `io::Stderr` (2).
    Parent(usize),
    /// A pipe end the command holds: the child's stream is that end.
    Pipe(Pipe),
}

impl fmt::Debug for Stdio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stdio::Inherit => f.write_str("Inherit"),
            Stdio::Null => f.write_str("Null"),
            Stdio::MakePipe => f.write_str("MakePipe"),
            Stdio::File(file) => f.debug_tuple("File").field(&file.descriptor()).finish(),
            Stdio::Parent(fd) => f.debug_tuple("Parent").field(fd).finish(),
            Stdio::Pipe(pipe) => f.debug_tuple("Pipe").field(&pipe.descriptor()).finish(),
        }
    }
}

impl From<ChildPipe> for Stdio {
    fn from(pipe: ChildPipe) -> Stdio {
        Stdio::Pipe(pipe)
    }
}

impl From<io::Stdout> for Stdio {
    fn from(_: io::Stdout) -> Stdio {
        Stdio::Parent(1)
    }
}

impl From<io::Stderr> for Stdio {
    fn from(_: io::Stderr) -> Stdio {
        Stdio::Parent(2)
    }
}

impl From<File> for Stdio {
    fn from(file: File) -> Stdio {
        Stdio::File(file)
    }
}

pub struct Command {
    program: OsString,
    args: Vec<OsString>,
    env: CommandEnv,
    cwd: Option<OsString>,
    stdin: Option<Stdio>,
    stdout: Option<Stdio>,
    stderr: Option<Stdio>,
}

impl Command {
    pub fn new(program: &OsStr) -> Command {
        Command {
            program: program.to_owned(),
            args: vec![program.to_owned()],
            env: Default::default(),
            cwd: None,
            stdin: None,
            stdout: None,
            stderr: None,
        }
    }

    pub fn arg(&mut self, arg: &OsStr) {
        self.args.push(arg.to_owned());
    }

    pub fn env_mut(&mut self) -> &mut CommandEnv {
        &mut self.env
    }

    pub fn cwd(&mut self, dir: &OsStr) {
        self.cwd = Some(dir.to_owned());
    }

    pub fn stdin(&mut self, stdin: Stdio) {
        self.stdin = Some(stdin);
    }

    pub fn stdout(&mut self, stdout: Stdio) {
        self.stdout = Some(stdout);
    }

    pub fn stderr(&mut self, stderr: Stdio) {
        self.stderr = Some(stderr);
    }

    pub fn get_program(&self) -> &OsStr {
        &self.program
    }

    pub fn get_args(&self) -> CommandArgs<'_> {
        let mut iter = self.args.iter();
        iter.next();
        CommandArgs { iter }
    }

    pub fn get_envs(&self) -> CommandEnvs<'_> {
        self.env.iter()
    }

    pub fn get_env_clear(&self) -> bool {
        self.env.does_clear()
    }

    pub fn get_current_dir(&self) -> Option<&Path> {
        self.cwd.as_ref().map(|cs| Path::new(cs))
    }

    pub fn spawn(
        &mut self,
        default: Stdio,
        needs_stdin: bool,
    ) -> io::Result<(Process, StdioPipes)> {
        // The environment is read as it stands — and the listing a clear
        // removes — inside the same lock the fork copies the group under:
        // no thread's set lands between the two.
        let _env = env::env_read_lock();
        let mut side = self.child_side()?;

        // The status pipe, first: the close-on-exec copy of its write end
        // is where the child reports, and where its end of file says the
        // exec took.
        let (reader, writer) = pipe::pipe()?;
        let status = cvt(raw::open(
            &format!("#d/{}\0", writer.descriptor()).into_bytes(),
            raw::OWRITE | raw::OCEXEC,
        ))?;
        drop(writer);
        // The parent's copies of everything the child dup's from, closed
        // once the fork is done — from whichever thread: the descriptor
        // table is the threads' one.
        let mut kept = Kept::default();
        kept.fds.push(status);

        // The streams.  What the child dup's from sits at 3 or above, so
        // no dup onto 0, 1 or 2 takes a source away from another.
        let null = Stdio::Null;
        let default_stdin = if needs_stdin { &default } else { &null };
        let (their_stdin, our_stdin) =
            to_child_stdio(self.stdin.as_ref().unwrap_or(default_stdin), true, &mut kept)?;
        let (their_stdout, our_stdout) =
            to_child_stdio(self.stdout.as_ref().unwrap_or(&default), false, &mut kept)?;
        let (their_stderr, our_stderr) =
            to_child_stdio(self.stderr.as_ref().unwrap_or(&default), false, &mut kept)?;
        // A parent that closed its own streams leaves the low slots free,
        // and the report's end may have landed in one: it moves up, where
        // the child's dups never write.
        let mut status = status;
        while status < 3 {
            let higher = cvt(raw::dup(status, -1))?;
            kept.fds.push(higher);
            status = higher;
        }

        side.stdio = [their_stdin, their_stdout, their_stderr];
        side.status = status;
        let slot = Arc::new(Slot::new());
        let theirs = slot.clone();
        let waiter = thread::Builder::new()
            .name("r9std: child waiter".into())
            .spawn(move || waiter_main(side, kept, reader, theirs));
        if let Err(e) = waiter {
            return Err(e);
        }
        let pid = slot.spawned()?;
        Ok((
            Process { pid, slot, status: None },
            StdioPipes { stdin: our_stdin, stdout: our_stdout, stderr: our_stderr },
        ))
    }

    /// `exec(2)` in this process: the program and its
    /// arguments replace this image, and the call returns only on failure,
    /// with the kernel's reason.
    ///
    /// Only what the caller set is applied: the streams it named are dup'd
    /// onto 0, 1 and 2, and its directory and environment changes are made
    /// — `child_side` first, so a bad name or argument is refused before
    /// any of them.  Nothing else: no descriptor at 3 or above is closed (a
    /// shell's redirections and its `/fd/N` names are the caller's), the
    /// note group is untouched, and there is no status pipe — `spawn`'s
    /// `in_child` is not this call's, its sweep and its report being the
    /// two behaviours a shell cannot have.
    pub fn exec(&mut self) -> io::Error {
        let _env = env::env_read_lock();
        let mut side = match self.child_side() {
            Ok(side) => side,
            Err(err) => return err,
        };
        // The streams the caller set; a source below 3 is copied up first,
        // and the copies and pipe ends live until the dups are made.
        let mut kept = Kept::default();
        let streams = [self.stdin.as_ref(), self.stdout.as_ref(), self.stderr.as_ref()];
        for (target, stream) in streams.into_iter().enumerate() {
            let Some(stream) = stream else { continue };
            match to_child_stdio(stream, target == 0, &mut kept) {
                Ok((source, _ours)) => side.stdio[target] = source,
                Err(err) => return err,
            }
        }
        for (target, source) in side.stdio.iter().enumerate() {
            if let Some(source) = source {
                if raw::dup(*source, target as i32) == -1 {
                    return last_error_io();
                }
            }
        }
        drop(kept);
        if let Some(cwd) = &side.cwd {
            if raw::chdir(cwd) == -1 {
                return last_error_io();
            }
        }
        for path in &side.removes {
            // A variable that is not there is gone already, as in the child.
            if let Err(err) = cvt(raw::remove(path))
                && err.kind() != io::ErrorKind::NotFound
            {
                return err;
            }
        }
        for (path, value) in &side.sets {
            let fd = match cvt(raw::create(path, raw::OWRITE, 0o664)) {
                Ok(fd) => fd,
                Err(err) => return err,
            };
            let written = env::write_all(fd, value);
            let _ = raw::close(fd);
            if let Err(err) = written {
                return err;
            }
        }
        let mut failure = None;
        for image in &side.images {
            if image.exec() {
                unreachable!("an exec that took the image returned to its caller")
            }
            if failure.is_none() {
                failure = Some(last_error_io());
            }
        }
        failure.unwrap_or_else(|| {
            io::const_error!(io::ErrorKind::NotFound, "the program's name matched no candidate")
        })
    }

    /// Everything the child will do before its exec, as the kernel takes
    /// it: the fork copies it with the address space, and the child reads
    /// it at the addresses it has now.  Whatever is wrong with the request
    /// is refused here, before any fork.
    fn child_side(&self) -> io::Result<ChildSide> {
        let cwd = match &self.cwd {
            Some(dir) => Some(terminated(dir.as_encoded_bytes())?),
            None => None,
        };
        let mut removes = Vec::new();
        let mut sets = Vec::new();
        if self.env.does_clear() {
            // Every variable the parent has goes first — its files, named.
            // The directory is read inside the caller's environment lock.
            if let Ok(entries) = crate::sys::fs::read_dir(Path::new("/env")) {
                for entry in entries.flatten() {
                    // A name that is no key is no variable to remove.
                    if let Ok(path) = env::path_of(&entry.file_name()) {
                        removes.push(path);
                    }
                }
            }
        }
        for (key, value) in self.env.iter() {
            let path = env::path_of(key)?;
            match value {
                Some(value) => sets.push((path, value.as_encoded_bytes().to_vec())),
                // Under a clear everything is gone already.
                None if !self.env.does_clear() => removes.push(path),
                None => {}
            }
        }
        let images = self.images()?;
        Ok(ChildSide { stdio: [None; 3], status: 0, cwd, removes, sets, images })
    }

    /// The candidate images for the program, in search order.  A name with
    /// a `/` in it (or a Plan 9 `#` device name) is exec'd as written; a
    /// bare name is looked for in the child's `path` list, then in `/bin`.
    fn images(&self) -> io::Result<Vec<Exec>> {
        let program = self.program.as_encoded_bytes();
        let args = || self.args.iter().map(|arg| arg.as_encoded_bytes());
        if program.contains(&b'/') || program.starts_with(b"#") {
            return Ok(vec![Exec::new(program, args())?]);
        }
        let mut images = Vec::new();
        for dir in self.search_dirs() {
            let path = join_program(&dir, program);
            images.push(Exec::new(&path, args())?);
        }
        Ok(images)
    }

    /// The directories a bare program name is searched in: the `path`
    /// entries the child will have, then `/bin` unless it is already there.
    fn search_dirs(&self) -> Vec<Vec<u8>> {
        let value = self.env_value(b"path").or_else(|| self.env_value(b"PATH"));
        let mut dirs = Vec::new();
        if let Some(value) = value {
            for dir in value.split(|&b| b == 0 || b == b':') {
                if !dir.is_empty() {
                    dirs.push(dir.to_vec());
                }
            }
        }
        if !dirs.iter().any(|dir| dir.as_slice() == b"/bin") {
            dirs.push(b"/bin".to_vec());
        }
        dirs
    }

    /// A variable's value as the child will have it: the command's own
    /// change when it made one, else this process's `/env/<key>`.
    fn env_value(&self, key: &[u8]) -> Option<Vec<u8>> {
        for (name, value) in self.env.iter() {
            if name.as_encoded_bytes() == key {
                return value.map(|value| value.as_encoded_bytes().to_vec());
            }
        }
        if self.env.does_clear() {
            return None;
        }
        env_file(key)
    }
}

/// A program name under a directory of the search list.
fn join_program(dir: &[u8], program: &[u8]) -> Vec<u8> {
    let mut path = Vec::with_capacity(dir.len() + 1 + program.len());
    path.extend_from_slice(dir);
    if !dir.ends_with(b"/") {
        path.push(b'/');
    }
    path.extend_from_slice(program);
    path
}

/// The bytes of `/env/<key>`, or `None` when the variable is not set.
fn env_file(key: &[u8]) -> Option<Vec<u8>> {
    let mut name = Vec::with_capacity(6 + key.len());
    name.extend_from_slice(b"/env/");
    name.extend_from_slice(key);
    name.push(0);
    let fd = raw::open(&name, raw::OREAD);
    if fd < 0 {
        return None;
    }
    let mut value = Vec::new();
    let read = env::read_all(fd as usize, &mut value);
    let _ = raw::close(fd as usize);
    read.ok()?;
    if value.last() == Some(&0) {
        value.pop();
    }
    Some(value)
}

/// The bytes with one NUL after them — or the error of a NUL inside, where
/// the kernel would stop reading the name.
fn terminated(bytes: &[u8]) -> io::Result<Vec<u8>> {
    if bytes.contains(&0) {
        return Err(io::const_error!(io::ErrorKind::InvalidInput, "the directory holds a NUL"));
    }
    let mut out = Vec::with_capacity(bytes.len() + 1);
    out.extend_from_slice(bytes);
    out.push(0);
    Ok(out)
}

/// One stream for the child: the descriptor it dup's from (`None`: it
/// keeps the parent's), and the parent's end of the pipe that was made.
fn to_child_stdio(
    stdio: &Stdio,
    readable: bool,
    kept: &mut Kept,
) -> io::Result<(Option<usize>, Option<Pipe>)> {
    match stdio {
        Stdio::Inherit => Ok((None, None)),
        Stdio::Null => {
            let fd =
                cvt(raw::open(b"/dev/null\0", if readable { raw::OREAD } else { raw::OWRITE }))?;
            kept.fds.push(fd);
            Ok((Some(source(fd, kept)?), None))
        }
        Stdio::MakePipe => {
            let (reader, writer) = pipe::pipe()?;
            let (child, ours) = if readable { (reader, writer) } else { (writer, reader) };
            let fd = child.descriptor();
            kept.pipes.push(child);
            Ok((Some(source(fd, kept)?), Some(ours)))
        }
        Stdio::File(file) => Ok((Some(source(file.descriptor(), kept)?), None)),
        Stdio::Parent(fd) => Ok((Some(source(*fd, kept)?), None)),
        Stdio::Pipe(pipe) => Ok((Some(source(pipe.descriptor(), kept)?), None)),
    }
}

/// The descriptor the child dup's a given one from: itself at 3 or above,
/// a copy otherwise — at 0, 1 or 2 another stream's dup would take it
/// away.
fn source(mut fd: usize, kept: &mut Kept) -> io::Result<usize> {
    while fd < 3 {
        fd = cvt(raw::dup(fd, -1))?;
        kept.fds.push(fd);
    }
    Ok(fd)
}

/// What stands open for the child until the fork is done: the parent's
/// copies, closed after it.  The pipes close themselves.
#[derive(Default)]
struct Kept {
    pipes: Vec<Pipe>,
    fds: Vec<usize>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        for fd in self.fds.drain(..).rev() {
            let _ = raw::close(fd);
        }
    }
}

/// The child's side of the spawn, built by the parent.
struct ChildSide {
    /// What descriptor each of the child's 0, 1 and 2 is dup'd from;
    /// `None` keeps the parent's.
    stdio: [Option<usize>; 3],
    /// The close-on-exec descriptor the child reports a failure to.
    status: usize,
    /// The working directory, NUL-terminated.
    cwd: Option<Vec<u8>>,
    /// `/env/<name>`s to remove, then to write — each NUL-terminated.
    removes: Vec<Vec<u8>>,
    sets: Vec<(Vec<u8>, Vec<u8>)>,
    /// The images and their argv, in the order to try them.
    images: Vec<Exec>,
}

impl ChildSide {
    /// The fork's child, from the fork to the exec: descriptors,
    /// directory, environment, image.  Only the floor's calls and this
    /// stack — no lock and no heap of the parent's copy is touched.  Never
    /// returns.
    fn in_child(&self) -> ! {
        for (target, source) in self.stdio.iter().enumerate() {
            if let Some(source) = source {
                if raw::dup(*source, target as i32) == -1 {
                    self.fail(STDIO);
                }
            }
        }
        // Everything but the streams and the report goes, up to the
        // highest open descriptor (`#d`): one left over here is one the
        // exec'd program holds for a sibling's pipe.
        for fd in 3..crate::sys::pal::os::fd_end() {
            if fd != self.status {
                let _ = raw::close(fd);
            }
        }
        if let Some(cwd) = &self.cwd {
            if raw::chdir(cwd) == -1 {
                self.fail(DIRECTORY);
            }
        }
        for path in &self.removes {
            // A variable that is not there is gone already: the namec
            // walk's "does not exist", the device's "nonexistent entry".
            if raw::remove(path) == -1 {
                let mut text = [0u8; raw::ERRMAX];
                let end = read_errstr(&mut text);
                if !contains(&text[..end], b"exist") {
                    self.fail_with(ENVIRONMENT, &text[..end]);
                }
            }
        }
        for (path, value) in &self.sets {
            let fd = raw::create(path, raw::OWRITE, 0o664);
            if fd == -1 {
                self.fail(ENVIRONMENT);
            }
            let fd = fd as usize;
            let mut text = [0u8; raw::ERRMAX];
            if let Err(end) = write_all(fd, value, &mut text) {
                let _ = raw::close(fd);
                self.fail_with(ENVIRONMENT, &text[..end]);
            }
            let _ = raw::close(fd);
        }
        // It returns only when the exec failed.  Every candidate is tried,
        // the first failure's words the ones reported, as rc's search does.
        let mut first = [0u8; raw::ERRMAX];
        let mut first_len = None;
        for image in &self.images {
            if image.exec() {
                unreachable!("`Exec::exec` returned neither way");
            }
            let mut text = [0u8; raw::ERRMAX];
            let end = read_errstr(&mut text);
            if first_len.is_none() {
                first[..end].copy_from_slice(&text[..end]);
                first_len = Some(end);
            }
        }
        match first_len {
            Some(end) => self.fail_with(EXEC, &first[..end]),
            None => self.fail(EXEC),
        }
    }

    /// The step that failed and the kernel's reason for it, to the parent;
    /// then the child is over.
    fn fail(&self, step: u8) -> ! {
        let mut text = [0u8; raw::ERRMAX];
        let end = read_errstr(&mut text);
        self.fail_with(step, &text[..end])
    }

    fn fail_with(&self, step: u8, text: &[u8]) -> ! {
        let mut report = [0u8; 1 + raw::ERRMAX];
        report[0] = step;
        let end = text.len().min(raw::ERRMAX);
        report[1..=end].copy_from_slice(&text[..end]);
        let _ = raw::pwrite(self.status, &report[..=end], raw::STREAM);
        let _ = raw::close(self.status);
        raw::exits(b"rust: a spawn's child could not exec")
    }
}

/// The kernel's last error as an `io::Error`, interned where the failing
/// call left it: `cvt` of the -1 the call answered, made after the fact.
fn last_error_io() -> io::Error {
    cvt(-1).unwrap_err()
}

/// Read the kernel's error string once into `text` (ERRSTR(41) swaps it
/// with empty bytes) and return its length before the NUL.
fn read_errstr(text: &mut [u8; raw::ERRMAX]) -> usize {
    *text = [0u8; raw::ERRMAX];
    raw::errstr(text);
    text.iter().position(|&b| b == 0).unwrap_or(text.len())
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// The whole of `bytes` through the descriptor, in the child's form: on
/// failure the error message is written into `err` and its length returned.
fn write_all(fd: usize, mut bytes: &[u8], err: &mut [u8; raw::ERRMAX]) -> Result<(), usize> {
    while !bytes.is_empty() {
        match raw::pwrite(fd, bytes, raw::STREAM) {
            n if n > 0 => bytes = &bytes[n as usize..],
            0 => {
                let msg = b"the file took nothing of a write";
                err[..msg.len()].copy_from_slice(msg);
                return Err(msg.len());
            }
            _ => {
                let end = read_errstr(err);
                if contains(&err[..end], b"interrupted") {
                    continue;
                }
                return Err(end);
            }
        }
    }
    Ok(())
}

/// The thread that forks the child, reads whether its exec took, and then
/// awaits it: the one process `await(2)` answers for this child.
fn waiter_main(side: ChildSide, kept: Kept, reader: Pipe, slot: Arc<Slot>) {
    let forked = rt::fork_child(move || side.in_child());
    // The parent's copies, from either outcome of the fork: a child has a
    // table of its own.
    drop(kept);
    let pid = match forked {
        Ok(pid) => pid,
        Err(e) => {
            slot.set(State::Failed(Some(e)));
            return;
        }
    };
    // The report: a byte is a step that failed; end of file is an exec.
    let mut report = Vec::new();
    let read = reader.read_to_end(&mut report);
    drop(reader);
    if !report.is_empty() {
        slot.set(State::Failed(Some(status_error(&report))));
        return;
    }
    if let Err(e) = read {
        slot.set(State::Failed(Some(e)));
        return;
    }
    slot.set(State::Running { pid });
    let status = await_one(pid);
    slot.set(State::Exited { pid, status });
}

/// `await(2)` for the one child this process has, until its record is
/// here; a record the kernel will not give is a status that says so.
fn await_one(pid: u32) -> ExitStatus {
    // A pid's digits, the three zeros, and a message twice its length
    // were every byte of it a quote.
    let mut buf = [0u8; 16 + 8 + 2 * raw::ERRMAX + 16];
    loop {
        let n = raw::await_child(&mut buf);
        if n >= 0 {
            if let Some((got, quoted)) = waitmsg::split(&buf[..n as usize]) {
                if got == pid {
                    return match waitmsg::unquote(quoted) {
                        Some(message) => ExitStatus::from_message(&message),
                        // A text the kernel's quoting does not explain is
                        // kept as it came: never a code.
                        None => ExitStatus::from_text(quoted),
                    };
                }
            }
            // Not this child's, or not a record: no other child is ours,
            // so it is read past.
            continue;
        }
        let mut text = [0u8; raw::ERRMAX];
        raw::errstr(&mut text);
        let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
        let error = &text[..end];
        if error == b"interrupted" {
            continue;
        }
        return ExitStatus::from_text(error);
    }
}

/// The report as the spawn's error: the exec's is the kernel's own words
/// as the os error they are, and another step's names the step.
fn status_error(report: &[u8]) -> io::Error {
    let (step, text) = report.split_first().unwrap_or((&EXEC, &[][..]));
    let slot = r9err::intern(text);
    if *step == EXEC {
        return io::Error::from_raw_os_error(slot);
    }
    io::Error::new(
        crate::sys::io::decode_error_kind(slot),
        format!("the child's {}: {}", step_name(*step), String::from_utf8_lossy(text)),
    )
}

/// What the thread that forks and the `Child` share: the spawn's outcome,
/// then the exit's.
struct Slot {
    state: Mutex<State>,
    changed: Condvar,
}

enum State {
    /// The fork is not done.
    Pending,
    /// There is no child: the fork, or the child before its exec, failed.
    Failed(Option<io::Error>),
    /// The child is running, and `pid` is it.
    Running { pid: u32 },
    /// The child has gone and its record is taken.
    Exited { pid: u32, status: ExitStatus },
}

impl Slot {
    fn new() -> Slot {
        Slot { state: Mutex::new(State::Pending), changed: Condvar::new() }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, new: State) {
        *self.lock() = new;
        self.changed.notify_all();
    }

    /// The spawn's outcome: the child's pid once its exec took — it may
    /// even have gone by now — or why there is no child.  A failure is
    /// handed to the one caller: the error is taken.
    fn spawned(&self) -> io::Result<u32> {
        let mut state = self.lock();
        loop {
            match &mut *state {
                State::Pending => {
                    state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner)
                }
                State::Running { pid } | State::Exited { pid, .. } => return Ok(*pid),
                State::Failed(error) => {
                    return Err(error.take().unwrap_or_else(|| {
                        io::const_error!(
                            io::ErrorKind::Other,
                            "the spawn failed, and its reason was already taken"
                        )
                    }));
                }
            }
        }
    }

    /// The status once the child has gone.
    fn exited(&self) -> Option<ExitStatus> {
        match &*self.lock() {
            State::Exited { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// The status, waiting for the child to go.
    fn wait(&self) -> ExitStatus {
        let mut state = self.lock();
        loop {
            match &*state {
                State::Exited { status, .. } => return *status,
                _ => state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner),
            }
        }
    }
}

pub struct Process {
    pid: u32,
    slot: Arc<Slot>,
    /// The status once read: a second wait, a `try_wait` and a kill answer
    /// from it.
    status: Option<ExitStatus>,
}

impl Process {
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// The note `kill` to the child: it ends with that message for its
    /// exit.  A child that has gone is nothing to kill — its status may
    /// even be read — and a kill asked for after the wait is answered as
    /// done, as the unix backend answers it.
    ///
    /// Posted at once after the spawn, it is the child's end (this
    /// module's "A kill").
    pub fn kill(&mut self) -> io::Result<()> {
        if self.status.is_some() || self.slot.exited().is_some() {
            return Ok(());
        }
        // "/proc/", the pid's digits, "/note" and the NUL.
        let mut path = [0u8; 6 + 10 + 5 + 1];
        path[..6].copy_from_slice(b"/proc/");
        let digits = decimal(self.pid, &mut path[6..16]);
        path[6 + digits..6 + digits + 5].copy_from_slice(b"/note");
        let path = &path[..6 + digits + 6];
        let fd = cvt(raw::open(path, raw::OWRITE))?;
        let written = env::write_all(fd, b"kill");
        let closed = cvt(raw::close(fd));
        if written.as_ref().is_err_and(|err| {
            err.raw_os_error().is_some_and(|code| r9err::message(code).contains("no such process"))
        }) {
            // The child went while its note was on its way.  The kernel
            // answers `no such process` for a child that is dying (its
            // exit record not read yet) and for one whose record was
            // read, its slot gone (`x86_64/src/proc.rs`: `push_note`,
            // `post_note`): nothing is left to kill either way, and a
            // kill that finds its child gone is answered as done.
            return Ok(());
        }
        written.and(closed.map(|_| ()))
    }

    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        let status = self.slot.wait();
        self.status = Some(status);
        Ok(status)
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        let Some(status) = self.slot.exited() else {
            return Ok(None);
        };
        self.status = Some(status);
        Ok(Some(status))
    }
}

/// `pid` in decimal into `buf`, from its start; the count of its digits.
fn decimal(mut n: u32, buf: &mut [u8]) -> usize {
    let mut digits = [0u8; 10];
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    buf[..digits.len() - i].copy_from_slice(&digits[i..]);
    digits.len() - i
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if f.alternate() {
            let mut debug_command = f.debug_struct("Command");
            debug_command.field("program", &self.program).field("args", &self.args);
            if !self.env.is_unchanged() {
                debug_command.field("env", &self.env);
            }
            if self.cwd.is_some() {
                debug_command.field("cwd", &self.cwd);
            }
            if self.stdin.is_some() {
                debug_command.field("stdin", &self.stdin);
            }
            if self.stdout.is_some() {
                debug_command.field("stdout", &self.stdout);
            }
            if self.stderr.is_some() {
                debug_command.field("stderr", &self.stderr);
            }
            debug_command.finish()
        } else {
            if let Some(ref cwd) = self.cwd {
                write!(f, "cd {cwd:?} && ")?;
            }
            if self.env.does_clear() {
                write!(f, "env -i ")?;
            } else {
                let mut any_removed = false;
                for (key, value_opt) in self.get_envs() {
                    if value_opt.is_none() {
                        if !any_removed {
                            write!(f, "env ")?;
                            any_removed = true;
                        }
                        write!(f, "-u {} ", key.to_string_lossy())?;
                    }
                }
            }
            for (key, value_opt) in self.get_envs() {
                if let Some(value) = value_opt {
                    write!(f, "{}={value:?} ", key.to_string_lossy())?;
                }
            }
            if self.program != self.args[0] {
                write!(f, "[{:?}] ", self.program)?;
            }
            write!(f, "{:?}", self.args[0])?;
            for arg in &self.args[1..] {
                write!(f, " {:?}", arg)?;
            }
            Ok(())
        }
    }
}

/// How a child ended: the code its exit message spells, or the message
/// itself where it spells none (see `waitmsg`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitStatus {
    code: Option<i32>,
    /// A message that is no code, kept once for the program's life; the
    /// status is `Copy`.
    message: Option<&'static str>,
}

impl Default for ExitStatus {
    fn default() -> ExitStatus {
        ExitStatus { code: Some(0), message: None }
    }
}

/// The exit messages that are no code, each kept once: a status is `Copy`,
/// so its message stands by address.
static MESSAGES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

impl ExitStatus {
    /// The status of an exit message: empty the code 0, a decimal its
    /// number, anything else itself.
    fn from_message(msg: &[u8]) -> ExitStatus {
        match waitmsg::code(msg) {
            Some(code) => ExitStatus { code: Some(code), message: None },
            None => ExitStatus::from_text(msg),
        }
    }

    /// The status of a message that is no code: a note the process died
    /// of, or a program's own words.
    fn from_text(msg: &[u8]) -> ExitStatus {
        let mut messages = MESSAGES.lock().unwrap_or_else(PoisonError::into_inner);
        let kept = match messages.iter().find(|kept| kept.as_bytes() == msg) {
            Some(kept) => *kept,
            None => {
                let kept: &'static str =
                    Box::leak(String::from_utf8_lossy(msg).into_owned().into_boxed_str());
                messages.push(kept);
                kept
            }
        };
        ExitStatus { code: None, message: Some(kept) }
    }

    /// Whether the process ended with the code 0.  A status that is no
    /// code is never that.
    pub fn exit_ok(&self) -> Result<(), ExitStatusError> {
        if self.code == Some(0) {
            Ok(())
        } else {
            Err(ExitStatusError { code: self.code.and_then(NonZero::new), message: self.message })
        }
    }

    pub fn code(&self) -> Option<i32> {
        self.code
    }

    /// The exit message where it is no code.
    pub(crate) fn message(&self) -> Option<&'static str> {
        self.message
    }
}

impl fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.code, self.message()) {
            (Some(code), _) => write!(f, "exit status: {code}"),
            (None, Some(message)) => write!(f, "exit message: {message}"),
            (None, None) => write!(f, "exit status: unknown"),
        }
    }
}

/// A status that is not the code 0: what `exit_ok` hands back.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ExitStatusError {
    code: Option<NonZero<i32>>,
    message: Option<&'static str>,
}

impl Into<ExitStatus> for ExitStatusError {
    fn into(self) -> ExitStatus {
        ExitStatus { code: self.code.map(NonZero::get), message: self.message }
    }
}

impl fmt::Debug for ExitStatusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExitStatusError")
            .field("code", &self.code)
            .field("message", &self.message)
            .finish()
    }
}

impl ExitStatusError {
    pub fn code(self) -> Option<NonZero<i32>> {
        self.code
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub struct ExitCode(u8);

impl fmt::Debug for ExitCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("r9_exit_status").field(&self.0).finish()
    }
}

impl ExitCode {
    pub const SUCCESS: ExitCode = ExitCode(0);
    pub const FAILURE: ExitCode = ExitCode(1);

    #[inline]
    pub fn as_i32(&self) -> i32 {
        self.0 as i32
    }
}

impl From<u8> for ExitCode {
    fn from(code: u8) -> Self {
        Self(code)
    }
}

pub struct CommandArgs<'a> {
    iter: crate::slice::Iter<'a, OsString>,
}

impl<'a> Iterator for CommandArgs<'a> {
    type Item = &'a OsStr;

    fn next(&mut self) -> Option<&'a OsStr> {
        self.iter.next().map(|os| &**os)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.iter.size_hint()
    }
}

impl<'a> ExactSizeIterator for CommandArgs<'a> {
    fn len(&self) -> usize {
        self.iter.len()
    }

    fn is_empty(&self) -> bool {
        self.iter.is_empty()
    }
}

impl<'a> fmt::Debug for CommandArgs<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter.clone()).finish()
    }
}

/// Two pipes drained at once: one in a thread of its own, since r9 has no
/// poll and no non-blocking read.  The thread's bytes land in a buffer the
/// two share; what is returned is the first stream's failure, then the
/// second's.
pub fn read_output(
    out: ChildPipe,
    stdout: &mut Vec<u8>,
    err: ChildPipe,
    stderr: &mut Vec<u8>,
) -> io::Result<()> {
    let theirs = Arc::new(Mutex::new(Vec::new()));
    let theirs_thread = theirs.clone();
    let reader = thread::Builder::new().name("r9std: process output".into()).spawn(move || {
        let mut buffer = theirs_thread.lock().unwrap_or_else(PoisonError::into_inner);
        err.read_to_end(&mut buffer)
    });
    let reader = match reader {
        Ok(reader) => reader,
        Err(e) => return Err(e),
    };
    let out_read = out.read_to_end(stdout);
    let err_read = match reader.join() {
        Ok(read) => read,
        Err(_) => Err(io::const_error!(io::ErrorKind::Other, "the second pipe's reader went")),
    };
    stderr.extend_from_slice(&theirs.lock().unwrap_or_else(PoisonError::into_inner));
    out_read?;
    err_read.map(drop)
}

/// Run the command, taking nothing on its input, and collect everything
/// it writes on its output and its error output.
pub fn output(cmd: &mut Command) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let (mut process, mut pipes) = cmd.spawn(Stdio::MakePipe, false)?;
    drop(pipes.stdin.take());
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    match (pipes.stdout.take(), pipes.stderr.take()) {
        (None, None) => {}
        (Some(out), None) => {
            out.read_to_end(&mut stdout)?;
        }
        (None, Some(err)) => {
            err.read_to_end(&mut stderr)?;
        }
        (Some(out), Some(err)) => read_output(out, &mut stdout, err, &mut stderr)?,
    }
    let status = process.wait()?;
    Ok((status, stdout, stderr))
}
