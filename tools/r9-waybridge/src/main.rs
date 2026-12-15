//! The `r9-waybridge` daemon: a Wayland Unix-socket front end for the
//! per-window `rio` translator.
//!
//! ```text
//! WAYLAND_DISPLAY=wayland-0 r9-waybridge --wsys-root /n/r9/dev
//! ```

#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use r9_waybridge::rio_bridge::{FsRioHost, Waybridge};
use r9_waybridge::wl_wire;

const READ_TIMEOUT: Duration = Duration::from_millis(50);

struct Args {
    socket: Option<PathBuf>,
    wsys_root: PathBuf,
    once: bool,
    help: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self { socket: None, wsys_root: PathBuf::from("/n/r9/dev"), once: false, help: false }
    }
}

fn main() {
    match run() {
        Ok(()) => {}
        Err(err) => {
            eprintln!("r9-waybridge: {err}");
            std::process::exit(1);
        }
    }
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    if args.help {
        print_usage();
        return Ok(());
    }
    let socket = socket_path(&args)?;
    if let Some(parent) = socket.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    remove_stale_socket(&socket)?;

    let listener =
        UnixListener::bind(&socket).map_err(|err| format!("bind {}: {err}", socket.display()))?;
    let _ = fs::set_permissions(&socket, fs::Permissions::from_mode(0o600));
    println!("r9-waybridge: listening on {}", socket.display());
    println!("r9-waybridge: rio namespace {}", args.wsys_root.display());

    let mut single = None;
    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let root = args.wsys_root.clone();
                let spawned = thread::Builder::new().name(String::from("waybridge-client")).spawn(
                    move || {
                        if let Err(err) = serve_client(stream, root) {
                            eprintln!("r9-waybridge: client: {err}");
                        }
                    },
                );
                match spawned {
                    Ok(handle) if args.once => {
                        single = Some(handle);
                        break;
                    }
                    Ok(_) => {}
                    Err(err) => eprintln!("r9-waybridge: spawn client: {err}"),
                }
            }
            Err(err) => eprintln!("r9-waybridge: accept: {err}"),
        }
    }
    if let Some(handle) = single {
        let _ = handle.join();
    }
    let _ = fs::remove_file(&socket);
    Ok(())
}

fn serve_client(stream: UnixStream, root: PathBuf) -> Result<(), String> {
    stream.set_read_timeout(Some(READ_TIMEOUT)).map_err(|err| format!("set timeout: {err}"))?;
    let mut bridge = Waybridge::new(FsRioHost::new(root));
    let result = client_loop(&mut bridge, stream);
    bridge.shutdown();
    result
}

fn client_loop(bridge: &mut Waybridge<FsRioHost>, mut stream: UnixStream) -> Result<(), String> {
    let mut buffer = Vec::with_capacity(16 * 1024);
    let mut chunk = [0u8; 8192];

    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buffer.extend_from_slice(&chunk[..n]);
                process_buffer(bridge, &mut stream, &mut buffer)?;
            }
            Err(err)
                if err.kind() == io::ErrorKind::WouldBlock
                    || err.kind() == io::ErrorKind::TimedOut => {}
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read: {err}")),
        }
        if let Err(err) = bridge.pump_host() {
            return Err(format!("host poll: {err}"));
        }
        flush_out(bridge, &mut stream)?;
    }
    flush_out(bridge, &mut stream).ok();
    Ok(())
}

fn process_buffer(
    bridge: &mut Waybridge<FsRioHost>,
    stream: &mut UnixStream,
    buffer: &mut Vec<u8>,
) -> Result<(), String> {
    loop {
        let size = match wl_wire::frame_size(buffer) {
            Ok(Some(size)) => size,
            Ok(None) => return Ok(()),
            Err(err) => return Err(format!("wire: {err}")),
        };
        if buffer.len() < size {
            return Ok(());
        }
        let Some(frame) = buffer.get(..size).map(<[u8]>::to_vec) else {
            return Ok(());
        };
        buffer.drain(..size);
        if let Err(err) = bridge.handle_frame(&frame) {
            return Err(format!("bridge: {err}"));
        }
        flush_out(bridge, stream)?;
    }
}

fn flush_out(bridge: &mut Waybridge<FsRioHost>, stream: &mut UnixStream) -> Result<(), String> {
    for frame in bridge.take_out() {
        stream.write_all(&frame).map_err(|err| format!("write: {err}"))?;
    }
    stream.flush().map_err(|err| format!("flush: {err}"))
}

/// Maximum path length that fits in `sockaddr_un.sun_path` excluding trailing NUL terminator.
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "openbsd",
    target_os = "netbsd"
))]
const MAX_SUN_PATH_LEN: usize = 103;

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "openbsd",
    target_os = "netbsd"
)))]
const MAX_SUN_PATH_LEN: usize = 107;

fn socket_path(args: &Args) -> Result<PathBuf, String> {
    let path = if let Some(path) = &args.socket {
        path.clone()
    } else {
        let display: OsString =
            env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| OsString::from("wayland-0"));
        let display = PathBuf::from(display);
        if display.is_absolute() {
            display
        } else {
            let runtime = match env::var_os("XDG_RUNTIME_DIR") {
                Some(dir) => PathBuf::from(dir),
                None => {
                    let temp = env::temp_dir();
                    // On Darwin, temp_dir() is /var/folders/.../T/ (49+ bytes) and sun_path is 104 bytes.
                    // If temp_dir() + display exceeds the safe sun_path budget, fall back to /tmp.
                    if temp.join(&display).as_os_str().len() > MAX_SUN_PATH_LEN
                        && Path::new("/tmp").is_dir()
                    {
                        PathBuf::from("/tmp")
                    } else {
                        temp
                    }
                }
            };
            runtime.join(display)
        }
    };

    if path.as_os_str().len() > MAX_SUN_PATH_LEN {
        return Err(format!(
            "socket path '{}' ({} bytes) exceeds platform sockaddr_un.sun_path limit of {} bytes",
            path.display(),
            path.as_os_str().len(),
            MAX_SUN_PATH_LEN
        ));
    }
    Ok(path)
}

fn remove_stale_socket(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => {
            fs::remove_file(path).map_err(|err| format!("remove stale {}: {err}", path.display()))
        }
        Ok(_) => Err(format!("{} exists and is not a socket", path.display())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("stat {}: {err}", path.display())),
    }
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--socket" => {
                args.socket = Some(PathBuf::from(iter.next().ok_or("--socket needs a path")?));
            }
            "--wsys-root" => {
                args.wsys_root = PathBuf::from(iter.next().ok_or("--wsys-root needs a path")?);
            }
            "--once" => args.once = true,
            "--help" | "-h" => args.help = true,
            other if other.starts_with("--socket=") => {
                args.socket = Some(PathBuf::from(&other["--socket=".len()..]));
            }
            other if other.starts_with("--wsys-root=") => {
                args.wsys_root = PathBuf::from(&other["--wsys-root=".len()..]);
            }
            other => return Err(format!("unknown argument {other:?}; try --help")),
        }
    }
    Ok(args)
}

fn print_usage() {
    println!(
        "r9-waybridge - Wayland guest to rio window proxy\n\
         \n\
         Usage: r9-waybridge [OPTIONS]\n\
         \n\
         Options:\n\
         \x20 --socket <PATH>       Wayland socket (default: $WAYLAND_DISPLAY)\n\
         \x20 --wsys-root <PATH>    mounted rio namespace (default: /n/r9/dev)\n\
         \x20 --once                serve one client, then exit\n\
         \x20 -h, --help            show this help"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_path_rejects_oversized_path() {
        let mut args = Args::default();
        let long_name = "a".repeat(MAX_SUN_PATH_LEN + 1);
        args.socket = Some(PathBuf::from(format!("/tmp/{long_name}")));
        assert!(socket_path(&args).is_err());
    }

    #[test]
    fn socket_path_defaults_respect_sun_path_budget() {
        let args = Args::default();
        let path = socket_path(&args).expect("default socket path fits in sun_path");
        assert!(path.as_os_str().len() <= MAX_SUN_PATH_LEN);
    }
}

