//! `rio`: a native Plan 9 graphical window manager, with the wsys server behind `--stdio`.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

fn main() {
    use rio::config::{CfgRoot, Invocation, StdFs, USAGE, env_override, parse_args, select};

    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("--seat" | "--persistent")) {
        let selection = select(None, env_override().as_deref(), &StdFs, &CfgRoot::default());
        if let Err(error) = rio::desktop::serve_session(selection, args[0] == "--persistent") {
            eprintln!("rio: {error}");
            std::process::exit(1);
        }
        return;
    }
    let invocation = match parse_args(&args) {
        Ok(invocation) => invocation,
        Err(_) => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    let selection = |config: Option<&str>| {
        select(config, env_override().as_deref(), &StdFs, &CfgRoot::default())
    };
    let result = match invocation {
        Invocation::Version => {
            println!("rio phase-12 native-desktop");
            return;
        }
        Invocation::Help => {
            println!("{USAGE}");
            return;
        }
        Invocation::Desktop { config } => rio::desktop::serve_native(selection(config.as_deref())),
        Invocation::Stdio => rio::serve_stdio(&rio::load_resolved(selection(None))),
        Invocation::WinShell(srv_path) => exec_window_shell(&srv_path),
    };
    if let Err(err) = result {
        eprintln!("rio: {err}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "r9")]
fn exec_window_shell(srv_path: &str) -> std::io::Result<()> {
    use std::fs::OpenOptions;
    use std::os::fd::AsFd;
    use std::os::r9::process::CommandExt;
    use std::os::r9::{MountFlags, Rfork, mount, rfork_self};
    use std::path::Path;
    use std::process::Command;

    rfork_self(Rfork::RFNAMEG)?;
    let srv = OpenOptions::new().read(true).write(true).open(srv_path)?;
    let winid = std::env::var("winid").unwrap_or_default();
    // Harvey's filsysmount: the window's tree on /mnt/wsys, then before /dev.
    let wsys = Path::new(rio::WSYS_MOUNT);
    match mount(srv.as_fd(), None, wsys, MountFlags::MREPL, &winid) {
        Ok(()) => std::os::r9::bind(wsys, Path::new("/dev"), MountFlags::MBEFORE)?,
        Err(error) => {
            eprintln!("rio: mount {}: {error}; mounting on /dev", rio::WSYS_MOUNT);
            mount(srv.as_fd(), None, Path::new("/dev"), MountFlags::MBEFORE, &winid)?;
        }
    }
    drop(srv);
    let err = Command::new("/bin/rc").arg("-i").exec();
    Err(err)
}

#[cfg(not(target_os = "r9"))]
fn exec_window_shell(_srv_path: &str) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "--win-shell is only supported on r9",
    ))
}
