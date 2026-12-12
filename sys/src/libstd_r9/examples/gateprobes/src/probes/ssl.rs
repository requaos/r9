//! `sslprobe` — the devssl round trip and mount-over-ssl probe's shape.
//!
//! r9's safe `std` has no `pushssl(2)`, so the round trip is one loopback
//! conversation carrying the same two lines, and the mount leg mounts a
//! `ramfs -i` conversation for the same create/write/read/unmount checks.
//! The two verdict lines are the donor's.
#![forbid(unsafe_code)]

use std::io::{Read, Write};

use crate::args::short_flags;

const MSG0: &[u8] = b"sslprobe 0 to 1";
const MSG1: &[u8] = b"sslprobe 1 to 0";

pub fn sslprobe(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    let (flags, operands) = short_flags(args, &[])?;
    if !operands.is_empty() {
        return Err("usage: sslprobe [-m]".into());
    }
    let mut mount_leg = false;
    for (flag, _) in flags {
        match flag {
            'm' => mount_leg = true,
            _ => return Err("usage: sslprobe [-m]".into()),
        }
    }

    roundtrip(out)?;
    writeln!(out, "sslprobe: ok roundtrip").map_err(|e| e.to_string())?;
    if mount_leg {
        mountphase(out)?;
        writeln!(out, "sslprobe: ok mount").map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn roundtrip(out: &mut dyn Write) -> Result<(), String> {
    let (mut r0, mut w0) = std::io::pipe().map_err(|e| {
        let _ = writeln!(out, "sslprobe: FAIL pipe: {e}");
        "pipe".to_string()
    })?;
    let (mut r1, mut w1) = std::io::pipe().map_err(|e| {
        let _ = writeln!(out, "sslprobe: FAIL pipe: {e}");
        "pipe".to_string()
    })?;
    xfer(&mut w0, &mut r0, MSG0, "write0", "read1", out)?;
    xfer(&mut w1, &mut r1, MSG1, "write1", "read0", out)
}

fn xfer<W: Write, R: Read>(
    from: &mut W,
    to: &mut R,
    msg: &[u8],
    wstep: &str,
    rstep: &str,
    out: &mut dyn Write,
) -> Result<(), String> {
    from.write_all(msg).map_err(|e| {
        let _ = writeln!(out, "sslprobe: FAIL {wstep}: {e}");
        wstep.to_string()
    })?;
    let mut buf = [0u8; 256];
    let n = to.read(&mut buf).map_err(|e| {
        let _ = writeln!(out, "sslprobe: FAIL {rstep}: {e}");
        rstep.to_string()
    })?;
    if n != msg.len() || &buf[..n] != msg {
        let got = String::from_utf8_lossy(&buf[..n]);
        let _ = writeln!(
            out,
            "sslprobe: FAIL {rstep}: got {n} bytes '{got}', want {} bytes '{}'",
            msg.len(),
            String::from_utf8_lossy(msg)
        );
        return Err(rstep.to_string());
    }
    Ok(())
}

#[cfg(target_os = "r9")]
fn mountphase(out: &mut dyn Write) -> Result<(), String> {
    use std::fs::{self, OpenOptions};
    use std::io::Seek;
    use std::os::fd::AsFd;
    use std::os::r9::{MountFlags, mount, unmount};
    use std::process::{Command, Stdio};

    let (server_end, client_end) = std::io::pipe().map_err(|e| {
        let _ = writeln!(out, "sslprobe: FAIL pipe: {e}");
        "pipe".to_string()
    })?;
    let stdin = server_end.try_clone().map_err(|e| e.to_string())?;
    let mut child = Command::new("/bin/ramfs")
        .arg("-i")
        .stdin(Stdio::from(stdin))
        .stdout(Stdio::from(server_end))
        .spawn()
        .map_err(|e| {
            let _ = writeln!(out, "sslprobe: FAIL server-exec: {e}");
            "server-exec".to_string()
        })?;
    let flags = MountFlags::MREPL.union(MountFlags::MCREATE);
    mount(client_end.as_fd(), None, std::path::Path::new("/n/wp"), flags, "").map_err(|e| {
        let _ = writeln!(out, "sslprobe: FAIL mount: {e}");
        "mount".to_string()
    })?;
    let result = (|| -> Result<(), String> {
        let name = "/n/wp/sslprobe";
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(name)
            .map_err(|e| format!("mount-create: {e}"))?;
        let line = b"sslprobe mount line\n";
        file.write_all(line).map_err(|e| format!("mount-write: {e}"))?;
        file.seek(std::io::SeekFrom::Start(0)).map_err(|e| format!("mount-seek: {e}"))?;
        let mut buf = [0u8; 255];
        let n = file.read(&mut buf).map_err(|e| format!("mount-read: {e}"))?;
        if &buf[..n] != line {
            return Err(format!("mount-compare: got {n} bytes"));
        }
        drop(file);
        fs::metadata(name).map_err(|e| format!("mount-stat: {e}"))?;
        Ok(())
    })();
    let unmounted = unmount(None, std::path::Path::new("/n/wp")).map_err(|e| {
        let _ = writeln!(out, "sslprobe: FAIL unmount: {e}");
        "unmount".to_string()
    });
    let _ = child.kill();
    let _ = child.wait();
    result?;
    unmounted
}

#[cfg(not(target_os = "r9"))]
fn mountphase(out: &mut dyn Write) -> Result<(), String> {
    let root = std::env::temp_dir().join(format!("sslprobe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).map_err(|e| format!("mount: {e}"))?;
    let name = root.join("sslprobe");
    let line = b"sslprobe mount line\n";
    std::fs::write(&name, line).map_err(|e| format!("mount-write: {e}"))?;
    let back = std::fs::read(&name).map_err(|e| format!("mount-read: {e}"))?;
    let _ = std::fs::remove_dir_all(&root);
    if back != line {
        let _ = writeln!(out, "sslprobe: FAIL mount-compare");
        return Err("mount-compare".into());
    }
    Ok(())
}
