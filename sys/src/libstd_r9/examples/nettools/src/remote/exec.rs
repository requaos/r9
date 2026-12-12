//! `import`, `rx` and `rexexec` — moving a remote file and running a
//! remote command over one TCP conversation.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use crate::cli::Args;
use crate::remote::ninep::Client;

/// Connect to `net!host!port` (or `host:port`).
pub fn connect(dial: &str) -> Result<TcpStream, String> {
    let (host, port) = if let Some((h, p)) = dial.rsplit_once(':') {
        if !h.contains('!') {
            let port: u16 = p.parse().map_err(|_| format!("bad port: {p}"))?;
            (h.to_string(), port)
        } else {
            crate::addr::parse_dial(dial)?
        }
    } else if dial.contains('!') {
        crate::addr::parse_dial(dial)?
    } else {
        (dial.to_string(), 17007)
    };
    TcpStream::connect((host.as_str(), port)).map_err(|e| format!("connect {dial}: {e}"))
}

/// `import [-o file] net!host!port [path]`: read one remote file.
pub fn cmd_import(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "o") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "import: {e}");
            return 2;
        }
    };
    let Some(dial) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: import [-o file] net!host!port [path]");
        return 2;
    };
    let path = a.operand(1).unwrap_or("/");
    let stream = match connect(dial) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "import: {e}");
            return 1;
        }
    };
    let mut client = Client::new(stream);
    let data = match client.read_file("glenda", path, 64 * 1024 * 1024) {
        Ok(d) => d,
        Err(e) => {
            let _ = writeln!(stderr, "import: {path}: {e}");
            return 1;
        }
    };
    let result = match a.value('o') {
        Some(out) => std::fs::write(out, &data).map_err(|e| format!("{out}: {e}")),
        None => stdout.write_all(&data).map_err(|e| e.to_string()),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(stderr, "import: {e}");
            1
        }
    }
}

/// `rx [-e] [-T] [-r] [-l user] net!host command...`: run a command,
/// carrying this process's standard streams over the connection.
pub fn cmd_rx(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "l") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "rx: {e}");
            return 2;
        }
    };
    let Some(dial) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: rx [-e] [-T] [-r] [-l user] net!host command...");
        return 2;
    };
    let command = a.operands[1..].join(" ");
    if command.is_empty() {
        let _ = writeln!(stderr, "rx: no command");
        return 2;
    }
    let mut stream = match connect(dial) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "rx: {e}");
            return 1;
        }
    };
    if let Err(e) = stream.write_all(command.as_bytes()).and_then(|_| stream.write_all(&[0])) {
        let _ = writeln!(stderr, "rx: {e}");
        return 1;
    }
    let mut reader = match stream.try_clone() {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "rx: {e}");
            return 1;
        }
    };
    let to_stdout = std::thread::spawn(move || {
        let _ = std::io::copy(&mut reader, &mut std::io::stdout());
    });
    // The local stdin is pumped until EOF; a half-close is the remote's EOF.
    let mut buf = [0u8; 8192];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if stream.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = to_stdout.join();
    let _ = stdout.flush();
    0
}

/// The command a rexexec conversation carries: bytes to the first NUL.
pub fn command_from(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|b| *b == 0)?;
    Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

fn run_command(stream: &mut TcpStream, command: &str) {
    use std::process::{Command, Stdio};
    let mut child = match Command::new("sh")
        .arg("-c")
        .arg(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(stream, "rexexec: {e}");
            return;
        }
    };
    if let (Some(mut input), Some(mut output), Some(mut errors)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    {
        let mut writer = match stream.try_clone() {
            Ok(s) => s,
            Err(_) => return,
        };
        let pump_in = std::thread::spawn(move || {
            let _ = std::io::copy(&mut writer, &mut input);
        });
        let mut err_out = match stream.try_clone() {
            Ok(s) => s,
            Err(_) => return,
        };
        let pump_err = std::thread::spawn(move || {
            let _ = std::io::copy(&mut errors, &mut err_out);
        });
        let _ = std::io::copy(&mut output, stream);
        let _ = pump_in.join();
        let _ = pump_err.join();
    }
    let _ = child.wait();
}

/// `rexexec`: listen for `command NUL` conversations.
pub fn cmd_rexexec(args: &[String], stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "a") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "rexexec: {e}");
            return 2;
        }
    };
    let addr = a.value('a').unwrap_or("0.0.0.0:17007");
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(stderr, "rexexec: bind {addr}: {e}");
            return 1;
        }
    };
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        let mut command = Vec::new();
        let mut byte = [0u8; 1];
        while let Ok(1) = stream.read(&mut byte) {
            command.push(byte[0]);
            if byte[0] == 0 {
                break;
            }
        }
        let Some(cmd) = command_from(&command) else { continue };
        run_command(&mut stream, &cmd);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rexexec_commands_end_at_nul() {
        assert_eq!(command_from(b"echo hi\0trailing").as_deref(), Some("echo hi"));
        assert_eq!(command_from(b"no terminator"), None);
    }

    #[test]
    fn dial_forms() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut_s = &mut s;
            let mut buf = [0u8; 3];
            mut_s.read_exact(&mut buf).unwrap();
            mut_s.write_all(&buf).unwrap();
        });
        let mut s = connect(&addr.to_string()).unwrap();
        s.write_all(b"abc").unwrap();
        let mut out = [0u8; 3];
        s.read_exact(&mut out).unwrap();
        assert_eq!(&out, b"abc");
        server.join().unwrap();
    }
}
