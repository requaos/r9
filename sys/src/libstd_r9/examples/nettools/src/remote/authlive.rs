//! The live [`Identity`]: `#¤/capuse`, `/srv/factotum`, newns and `#c/user`.

use r9_cmdlib::auth::{self, Identity};

/// The call listen hands a service on fd 0, unbuffered, so nothing past
/// the authentication bytes is read ahead of a child.
pub fn call_fd() -> Result<std::fs::File, String> {
    let path = if cfg!(target_os = "r9") { "#d/0" } else { "/dev/fd/0" };
    std::fs::OpenOptions::new().read(true).write(true).open(path).map_err(|e| format!("opening {path}: {e}"))
}

/// The running process.
pub struct LiveIdentity;

impl Identity for LiveIdentity {
    fn capuse(&mut self, cap: &str) -> Result<(), String> {
        auth::write_capuse(cap)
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
        let file = file.unwrap_or("/lib/namespace");
        #[cfg(target_os = "r9")]
        {
            init::newns::load(&mut init::newns::LiveNamespace, user, file)
        }
        #[cfg(not(target_os = "r9"))]
        {
            Err(format!("newns {user} {file}: a new namespace is an r9 target's"))
        }
    }

    fn become_none(&mut self) -> Result<(), String> {
        auth::write_none()
    }
}
