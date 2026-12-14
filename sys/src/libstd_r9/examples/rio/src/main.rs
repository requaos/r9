//! `rio`: a native Plan 9 graphical window manager, with the wsys server behind `--stdio`.

#![forbid(unsafe_code)]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version") {
        println!("rio phase-12 native-desktop");
        return;
    }
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("usage: rio [--stdio] [--version]");
        return;
    }
    let result = match args.as_slice() {
        [] => rio::desktop::serve_native(),
        [flag] if flag == "--stdio" => rio::serve_stdio(),
        [flag, srv_path] if flag == "--win-shell" => exec_window_shell(srv_path),
        _ => {
            eprintln!("usage: rio [--stdio] [--version]");
            std::process::exit(2);
        }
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
    mount(srv.as_fd(), None, Path::new("/dev"), MountFlags::MBEFORE, "")?;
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
