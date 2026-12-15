use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use r9_waybridge::wl_wire::{self, Arg, Interface};

fn temp_root() -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let temp = std::env::temp_dir();
    // macOS sockaddr_un.sun_path is 104 bytes including NUL terminator.
    // Default Darwin temp_dir (/var/folders/.../T/) combined with long prefixes
    // and socket subpaths exceeds 103 chars. Use a short prefix and fall back
    // to /tmp if the base temp directory path is too long.
    let base = if temp.as_os_str().len() > 40 && std::path::Path::new("/tmp").is_dir() {
        PathBuf::from("/tmp")
    } else {
        temp
    };
    base.join(format!("r9wb-{}-{nanos}", std::process::id()))
}

#[test]
fn daemon_accepts_a_wayland_socket_and_serves_registry_globals() {
    let root = temp_root();
    let socket = root.join("wayland-0");
    fs::create_dir_all(root.join("wsys").join("new")).unwrap();
    fs::write(root.join("wsys").join("new").join("winid"), b"42\n").unwrap();
    fs::write(root.join("snarf"), b"").unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_r9-waybridge"))
        .arg("--socket")
        .arg(&socket)
        .arg("--wsys-root")
        .arg(&root)
        .arg("--once")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !socket.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(socket.exists(), "daemon did not create {}", socket.display());

    let mut stream = UnixStream::connect(&socket).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let request = wl_wire::encode_request(1, Interface::WlDisplay, 1, &[Arg::NewId(2)]).unwrap();
    stream.write_all(&request).unwrap();

    let mut buffer = Vec::new();
    let mut globals = Vec::new();
    while globals.len() < 5 {
        let mut chunk = [0u8; 4096];
        let count = stream.read(&mut chunk).unwrap();
        assert!(count > 0, "daemon closed before globals");
        buffer.extend_from_slice(&chunk[..count]);
        while let Ok(Some(size)) = wl_wire::frame_size(&buffer) {
            if buffer.len() < size {
                break;
            }
            let frame = buffer[..size].to_vec();
            buffer.drain(..size);
            let raw = wl_wire::parse_frame(&frame).unwrap().0;
            if raw.opcode == 0 {
                let args = wl_wire::decode_args(
                    raw.payload,
                    Interface::WlRegistry.event(0).unwrap().signature,
                )
                .unwrap();
                globals.push(args[1].as_str().unwrap().to_owned());
            }
        }
    }
    assert_eq!(
        globals,
        vec!["wl_compositor", "wl_shm", "wl_seat", "xdg_wm_base", "wl_data_device_manager"]
    );

    drop(stream);
    let status = child.wait().unwrap();
    assert!(status.success());
    let _ = fs::remove_dir_all(root);
}
