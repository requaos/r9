//! `import`, `rx` and `rexexec` — moving a remote file and running a
//! remote command over one TCP conversation.

use std::io::{Read, Write};
use std::net::TcpStream;

use r9_cmdlib::auth::{AuthRpc, FactotumRpc, Identity, auth_chuid, fauth_proxy};

use crate::cli::Args;
use crate::remote::authlive::{LiveIdentity, call_fd};
use crate::remote::ninep::Client;

/// ndb/common's rexexec port (17007 is exportfs).
pub const REXEXEC_PORT: u16 = 17009;

/// Connect to `net!host!port` (or `host:port`), exportfs's port for a bare host.
pub fn connect(dial: &str) -> Result<TcpStream, String> {
    connect_port(dial, 17007)
}

/// Connect, with `default_port` for a bare host.
pub fn connect_port(dial: &str, default_port: u16) -> Result<TcpStream, String> {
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
        (dial.to_string(), default_port)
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
    let mut stream = match connect_port(dial, REXEXEC_PORT) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "rx: {e}");
            return 1;
        }
    };
    let auth = stream.try_clone().map_err(|e| e.to_string()).and_then(|mut rd| {
        let mut rpc = FactotumRpc::open()?;
        fauth_proxy(&mut rd, &mut stream, &mut rpc, "proto=p9any role=client")
    });
    if let Err(e) = auth {
        let _ = writeln!(stderr, "rx: auth_proxy: {e}");
        return 1;
    }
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

/// rexexec.c's command read: a byte at a time to the NUL, at most 8192 bytes.
pub fn read_command<R: Read + ?Sized>(rd: &mut R) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match rd.read(&mut byte) {
            Ok(1) => {}
            _ => return Err("can't read command".into()),
        }
        if byte[0] == 0 {
            break;
        }
        buf.push(byte[0]);
        if buf.len() == 8191 {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// rexexec.c:18-35: p9any as the server, refuse none, become the caller,
/// then read the command.  Nothing is read or run before auth succeeds.
pub fn rexexec_login<R, W, A, I>(
    rd: &mut R,
    wr: &mut W,
    rpc: Result<A, String>,
    id: &mut I,
) -> Result<String, String>
where
    R: Read + ?Sized,
    W: Write + ?Sized,
    A: AuthRpc,
    I: Identity,
{
    let mut rpc = rpc.map_err(|e| format!("auth_proxy: {e}"))?;
    let ai = fauth_proxy(rd, wr, &mut rpc, "proto=p9any role=server")
        .map_err(|e| format!("auth_proxy: {e}"))?;
    if ai.cuid == "none" {
        return Err("rexexec by none disallowed".into());
    }
    auth_chuid(&ai, None, id).map_err(|e| format!("auth_chuid: {e}"))?;
    read_command(rd)
}

/// `rexexec [netdir]`: run by listen with the call on fds 0 and 1; it
/// never listens itself.
pub fn cmd_rexexec(args: &[String], stderr: &mut dyn Write) -> i32 {
    if let Err(e) = Args::parse(args, "") {
        let _ = writeln!(stderr, "rexexec: {e}");
        return 2;
    }
    let call = call_fd().and_then(|rd| rd.try_clone().map(|wr| (rd, wr)).map_err(|e| e.to_string()));
    let (mut rd, mut wr) = match call {
        Ok(pair) => pair,
        Err(e) => {
            let _ = writeln!(stderr, "rexexec: {e}");
            return 1;
        }
    };
    let cmd = match rexexec_login(&mut rd, &mut wr, FactotumRpc::open(), &mut LiveIdentity) {
        Ok(cmd) => cmd,
        Err(e) => {
            let _ = writeln!(stderr, "rexexec: {e}");
            return 1;
        }
    };
    match std::process::Command::new("/bin/rc").arg("-lc").arg(&cmd).env("service", "rx").status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            let _ = writeln!(stderr, "rexexec: can't exec rc: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_cmdlib::auth::mock::{NoFactotum, RecordingIdentity, ScriptRpc, p9any_server};
    use std::net::TcpListener;

    #[test]
    fn rexexec_commands_end_at_nul() {
        assert_eq!(command_from(b"echo hi\0trailing").as_deref(), Some("echo hi"));
        assert_eq!(command_from(b"no terminator"), None);
        assert_eq!(read_command(&mut &b"echo hi\0rest"[..]).unwrap(), "echo hi");
        assert!(read_command(&mut &b"no nul"[..]).is_err());
    }

    #[test]
    fn rexexec_refuses_an_unauthenticated_client() {
        let mut id = RecordingIdentity::default();
        let mut peer: &[u8] = b"rm -rf /\0";
        let mut out = Vec::new();
        let err = rexexec_login(&mut peer, &mut out, Ok(NoFactotum), &mut id).unwrap_err();
        assert!(err.starts_with("auth_proxy:"), "{err}");
        assert_eq!(peer, b"rm -rf /\0", "the command is never read");
        assert!(id.caps.is_empty() && id.namespaces.is_empty());

        let missing: Result<NoFactotum, String> = Err("opening /mnt/factotum/rpc: not found".into());
        assert!(rexexec_login(&mut &b"echo\0"[..], &mut Vec::new(), missing, &mut id).is_err());

        let refused = ScriptRpc::new().expect("start", b"", b"ok").expect("read", b"", b"ok v.2 p9sk1@dom\0");
        let refused = refused.expect("read", b"", b"phase").expect("write", b"", b"error auth failed");
        let err = rexexec_login(&mut &b"bogus"[..], &mut Vec::new(), Ok(refused), &mut id).unwrap_err();
        assert!(err.contains("auth failed"), "{err}");
        assert!(id.caps.is_empty());
    }

    #[test]
    fn rexexec_refuses_none() {
        let mut id = RecordingIdentity::default();
        let rpc = p9any_server(b"v.2 p9sk1@dom\0", b"p9sk1 dom\0", "none");
        let mut peer: &[u8] = b"p9sk1 dom\0echo hi\0";
        let err = rexexec_login(&mut peer, &mut Vec::new(), Ok(rpc), &mut id).unwrap_err();
        assert_eq!(err, "rexexec by none disallowed");
        assert!(id.caps.is_empty());
    }

    #[test]
    fn rexexec_runs_as_the_authenticated_user() {
        let mut id = RecordingIdentity::default();
        let rpc = p9any_server(b"v.2 p9sk1@dom\0", b"p9sk1 dom\0", "norbert");
        let mut peer: &[u8] = b"p9sk1 dom\0echo ok\0";
        let mut out = Vec::new();
        let cmd = rexexec_login(&mut peer, &mut out, Ok(rpc), &mut id).unwrap();
        assert_eq!(cmd, "echo ok");
        assert_eq!(out, b"v.2 p9sk1@dom\0");
        assert_eq!(id.caps, ["glenda@norbert@key"]);
        assert_eq!(id.namespaces, [("norbert".to_string(), None)]);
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
