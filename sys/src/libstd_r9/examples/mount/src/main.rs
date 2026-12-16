//! `mount` — Plan 9's mount in Rust for r9: the thin shell over its core
//! (`lib.rs`): the bytes, the ORDWR service, the std's `mount`, and the
//! donor's note seam — its handler cannot write, so a note ends the
//! process with its message (the one recorded deviation).
//!
//! r9 has no `fauth(2)`: the answer is the one a server that needs no
//! authentication gives, so without `-n` the mount is made with no auth
//! descriptor, as the donor's `amount0` does then.

use mount::Flags;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::os::r9::MountFlags as Flag;
use std::os::r9::note::{Action, on_note};
use std::path::Path;

struct TheNameSpace;

/// An auth descriptor this kernel never gives (no `fauth` syscall).
enum NoAuth {}

impl mount::Sys for TheNameSpace {
    type Service = File;
    type Auth = NoAuth;

    fn open_service(&mut self, service: &OsStr) -> Result<File, String> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).open(Path::new(service)).map_err(|e| e.to_string())
    }

    fn fauth(&mut self, _service: &File, _aname: &OsStr) -> Result<NoAuth, String> {
        Err("fauth: no authentication in this kernel".into())
    }

    fn auth_proxy(&mut self, auth: &NoAuth, _keyspec: &[u8]) -> Result<(), String> {
        match *auth {}
    }

    fn mount(
        &mut self,
        fd: &File,
        _auth: Option<&NoAuth>,
        dir: &OsStr,
        flags: Flags,
        spec: &OsStr,
    ) -> Result<(), String> {
        let Flags { before, after, create, cache } = flags;
        let word = [
            (before, Flag::MBEFORE),
            (after, Flag::MAFTER),
            (create, Flag::MCREATE),
            (cache, Flag::MCACHE),
        ]
        .into_iter()
        .filter(|(set, _)| *set)
        .fold(Flag::MREPL, |word, (_, flag)| word | flag);
        std::os::r9::mount(fd.as_fd(), None, Path::new(dir), word, spec.as_encoded_bytes())
            .map_err(|error| error.to_string())
    }

    fn close(&mut self, _service: File) {}
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let _ = on_note(|_| Action::Default);
    let mut name_space = TheNameSpace;
    let mut err = io::stderr().lock();
    let status = mount::run(&args, &mut name_space, &mut err);
    let _ = err.flush();
    std::os::r9::exit(status.message());
}
