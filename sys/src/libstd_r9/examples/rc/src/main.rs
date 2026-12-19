//! The r9 shell: `rc`'s process boundary over `std::fs`, `std::os::r9` and
//! `CommandExt::exec`, and the startup that hands the core its flags, its
//! `/env` and its rcmain.
//!
//! The core (`lib.rs`, `interp.rs`) owns the language — the parser, the
//! words, the redirection stack and the process shapes as [`Child`]
//! descriptions — along with the builtins, the raw `/env`
//! store, the traps and the startup.  This file owns the process, and it
//! is small on purpose:
//!
//! - files through `std::fs`: `file`'s `File` wrappers are
//!   `ManuallyDrop`, so a descriptor the shell holds stays open as it
//!   should (the shell's table is the kernel's);
//! - a child through `std::os::r9::fork`, never `Command::spawn`
//!   (the std's spawn closes descriptors 3..32 and forks with
//!   `RFNOTEG`, both of which a shell cannot have);
//! - an exec through `CommandExt::exec`, which never sweeps or re-groups;
//! - a wait through `std::os::r9::wait` — every child is this program's
//!   fork, so no `Child` waiter competes for `await(2)`;
//! - the variables of `/env` as raw files (`env.rs`), never `std::env`'s
//!   variables (the std's environment turns a NUL list into
//!   one space-joined word); and
//! - the command stream one byte at a time through `read(2)`, never a
//!   buffered reader (a buffer reads past the command the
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
//! `fd2path(2)` is no public seam either; `Isatty` falls back to
//! `std::io::IsTerminal` through `Sys::is_terminal`.

#![allow(unexpected_cfgs)]

#[cfg(not(target_os = "r9"))]
fn main() {
    eprintln!("rc shell is r9-only; run host unit tests with `cargo test --lib`");
    std::process::exit(1);
}

#[cfg(target_os = "r9")]
#[rustfmt::skip]
mod r9_shell {

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, IsTerminal, Read, Seek, SeekFrom, Write};
use std::mem::ManuallyDrop;
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::os::r9::fs::{MetadataExt, OpenOptionsExt};
use std::os::r9::note::{self, Action};
use std::os::r9::process::CommandExt;
use std::path::Path;
use std::process::{self, Command};
use std::sync::OnceLock;

use rc::builtins;
use rc::env::{self, EnvStore};
use rc::interp::{Hooks, Interp, State};
use rc::startup;
use rc::sys::{Child, Fd, NoteAction, OpenMode, Stat, Sys};
use rc::trap;
use rc::word::Vars;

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

/// `/dev/consctl` `rawon` for one line edit; dropping writes `rawoff`
/// before the shell parses or runs the submitted command.
struct RawModeGuard {
    ctl: Option<File>,
}

impl RawModeGuard {
    fn enter() -> Option<Self> {
        let mut ctl = OpenOptions::new().write(true).open("/dev/consctl").ok()?;
        ctl.write_all(b"rawon").ok()?;
        Some(Self { ctl: Some(ctl) })
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        if let Some(mut ctl) = self.ctl.take() {
            let _ = ctl.write_all(b"rawoff");
        }
    }
}

impl rc::line_edit::RawGuard for RawModeGuard {}

fn enter_raw_mode() -> Option<Box<dyn rc::line_edit::RawGuard>> {
    Some(Box::new(RawModeGuard::enter()?))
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
            let fd = self.dup_open(&device)?;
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

    fn is_terminal(&mut self, fd: Fd) -> bool {
        file(fd).is_terminal()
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
        let mut entry = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(name(&env_path(name_)))?;
        entry.write_all(value)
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

impl R9Sys {
    /// The `#d/old` open the dup needs.  devdup checks the requested
    /// access against the referenced chan's own (or ORDWR): `OREAD` for a
    /// fd opened `OWRITE` is `devdup: mode mismatch with the referenced
    /// fd`.  The caller does not know the mode — fd 0/1/2 and pipes are
    /// inherited or made here — so the three access modes are tried in
    /// turn; the kernel's check admits the chan's own and any for an
    /// `ORDWR` one, and the returned chan keeps its own mode either way.
    fn dup_open(&mut self, device: &[u8]) -> io::Result<Fd> {
        let mut last = io::Error::other("#d: no access mode opens the referenced fd");
        for mode in [OpenMode::Read, OpenMode::Write, OpenMode::ReadWrite] {
            match Sys::open(self, device, mode) {
                Ok(fd) => return Ok(fd),
                Err(error) => last = error,
            }
        }
        Err(last)
    }
}

/// The core's `rfork` bits mapped to the std's (`sys.rs`'s numbers).
fn rfork(flags: u32) -> std::os::r9::Rfork {
    let mut word = std::os::r9::Rfork::default();
    for (core, std) in [
        (rc::sys::RFNAMEG, std::os::r9::Rfork::RFNAMEG),
        (rc::sys::RFENVG, std::os::r9::Rfork::RFENVG),
        (rc::sys::RFFDG, std::os::r9::Rfork::RFFDG),
        (rc::sys::RFNOTEG, std::os::r9::Rfork::RFNOTEG),
        (rc::sys::RFCNAMEG, std::os::r9::Rfork::RFCNAMEG),
        (rc::sys::RFCENVG, std::os::r9::Rfork::RFCENVG),
        (rc::sys::RFCFDG, std::os::r9::Rfork::RFCFDG),
    ] {
        if flags & core != 0 {
            word = word.union(std);
        }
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

pub fn run() {
    let mut args = std::env::args_os();
    let argv0 = args.next().map(|arg| arg.as_encoded_bytes().to_vec()).unwrap_or_default();
    let rest: Vec<Vec<u8>> = args.map(|arg| arg.as_encoded_bytes().to_vec()).collect();

    let mut sys = R9Sys;
    let terminal = startup::isatty(&mut sys, Fd(0));
    let options = match startup::parse(&argv0, &rest, terminal) {
        Ok(options) => options,
        Err(()) => {
            let _ = sys.write(Fd(2), startup::USAGE);
            sys.exits(b"bad flags");
        }
    };

    let mut store = EnvStore::new();
    if let Err(error) = store.vinit(&mut sys) {
        let mut line = b"rc: can't open /env: ".to_vec();
        line.extend_from_slice(error.to_string().as_bytes());
        line.push(b'\n');
        let _ = sys.write(Fd(2), &line);
    }

    let mut state = State::new(store);
    state.mypid = sys.getpid();
    state.flags = options.flags;
    state.iflag = options.flags.i;
    state.raw_mode_factory = Some(enter_raw_mode);
    startup::set_startup_vars(&mut state.vars, &options, state.mypid);
    state.vars.set_n(0, options.operands.clone());

    let _ = trap::install(&mut sys);

    let hooks = Hooks::default()
        .with_builtin(builtins::dispatch::<R9Sys, EnvStore>)
        .with_dotrap(trap::dotrap::<R9Sys, EnvStore>)
        .with_updenv(env::updenv::<R9Sys>);
    let boot = startup::loadboot(options.rcmain());
    let mut interp = Interp::new(&mut sys, &mut state, &hooks);
    let _ = interp.eval_text(&boot);
    interp.exit()
}

}

#[cfg(target_os = "r9")]
fn main() {
    r9_shell::run()
}
