//! The live [`Identity`]: `#¤/capuse`, `/srv/factotum`, newns and `#c/user`.

#![allow(unexpected_cfgs)]

use super::{Identity, write_capuse, write_none};

/// The call listen hands a service on fd 0, unbuffered, so nothing past
/// the authentication bytes is read ahead of a child.
pub fn call_fd() -> Result<std::fs::File, String> {
    let path = if cfg!(target_os = "r9") { "#d/0" } else { "/dev/fd/0" };
    std::fs::OpenOptions::new().read(true).write(true).open(path).map_err(|e| format!("opening {path}: {e}"))
}

/// The call as a reader and a writer.
pub fn call_pair() -> Result<(std::fs::File, std::fs::File), String> {
    let rd = call_fd()?;
    let wr = rd.try_clone().map_err(|e| e.to_string())?;
    Ok((rd, wr))
}

/// The running process.
pub struct LiveIdentity;

impl Identity for LiveIdentity {
    fn capuse(&mut self, cap: &str) -> Result<(), String> {
        write_capuse(cap)
    }

    fn mount_factotum(&mut self) {
        #[cfg(target_os = "r9")]
        {
            use std::os::fd::AsFd;
            use std::os::r9::{MountFlags, mount};
            if let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open("/srv/factotum") {
                let _ = mount(f.as_fd(), None, std::path::Path::new("/mnt"), MountFlags::MREPL, "");
            }
        }
    }

    fn newns(&mut self, user: &str, file: Option<&str>) -> Result<(), String> {
        #[cfg(target_os = "r9")]
        {
            let report = init::newns::load(&mut init::newns::LiveNamespace, user, file)?;
            for line in report.errors {
                eprintln!("newns: {line}");
            }
            Ok(())
        }
        #[cfg(not(target_os = "r9"))]
        {
            let file = file.unwrap_or("/lib/namespace");
            Err(format!("newns {user} {file}: a new namespace is an r9 target's"))
        }
    }

    fn become_none(&mut self) -> Result<(), String> {
        write_none()
    }
}
