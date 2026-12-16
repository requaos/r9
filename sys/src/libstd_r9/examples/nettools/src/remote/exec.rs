//! `import`, `rx` and `rexexec` — moving a remote file and running a
//! remote command over one TCP conversation.

use std::io::{Read, Write};
use std::net::TcpStream;

use r9_cmdlib::auth::{AuthInfo, Identity, auth_chuid};

use crate::cli::Args;
use crate::remote::ninep::Client;
use r9_cmdlib::auth::live::{LiveIdentity, call_pair};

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

/// How rx and rexexec prove who is on each end of the conversation.
///
/// Mesh-only: the mesh domain authority (MeshCerts + CRL) is the only
/// identity authority, so the one method to come is factotum
/// `proto=noise_ik` (Noise_IKpsk2) relayed with `fauth_proxy`.  Plan 9
/// ticket auth (p9any/p9sk1 via authsrv) is legacy and is not offered.
pub trait AuthMethod {
    /// `Err` when this method cannot authenticate anyone; checked before any I/O.
    fn ready(&self) -> Result<(), String>;
    /// The server role: who the caller is.
    fn server(&mut self, rd: &mut dyn Read, wr: &mut dyn Write) -> Result<AuthInfo, String>;
    /// The client role.
    fn client(&mut self, rd: &mut dyn Read, wr: &mut dyn Write) -> Result<(), String>;
}

/// The only method today: mesh authentication is not implemented, so
/// every conversation is refused.
#[derive(Debug, Default)]
pub struct MeshPending;

/// Why every rx/rexexec conversation is refused.
pub const MESH_REQUIRED: &str = "remote execution needs mesh authentication (MeshCert, proto=noise_ik), which is not yet implemented";

impl AuthMethod for MeshPending {
    fn ready(&self) -> Result<(), String> {
        Err(MESH_REQUIRED.into())
    }
    fn server(&mut self, _rd: &mut dyn Read, _wr: &mut dyn Write) -> Result<AuthInfo, String> {
        Err(MESH_REQUIRED.into())
    }
    fn client(&mut self, _rd: &mut dyn Read, _wr: &mut dyn Write) -> Result<(), String> {
        Err(MESH_REQUIRED.into())
    }
}

/// `rx [-e] [-T] [-r] [-l user] net!host command...`: run a command,
/// carrying this process's standard streams over the connection.
pub fn cmd_rx(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    rx_with(&mut MeshPending, args, stdin, stdout, stderr)
}

/// `rx` over a given auth method; an unready method refuses before dialing.
pub fn rx_with<M: AuthMethod>(
    method: &mut M,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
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
    if let Err(e) = method.ready() {
        let _ = writeln!(stderr, "rx: {e}");
        return 1;
    }
    let mut stream = match connect_port(dial, REXEXEC_PORT) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "rx: {e}");
            return 1;
        }
    };
    let auth = stream
        .try_clone()
        .map_err(|e| e.to_string())
        .and_then(|mut rd| method.client(&mut rd, &mut stream));
    if let Err(e) = auth {
        let _ = writeln!(stderr, "rx: auth: {e}");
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

/// rexexec.c:18-35: authenticate as the server, refuse none, become the
/// caller, then read the command.  Nothing is read or run before auth succeeds.
pub fn rexexec_login<R, W, M, I>(
    rd: &mut R,
    wr: &mut W,
    method: &mut M,
    id: &mut I,
) -> Result<String, String>
where
    R: Read,
    W: Write,
    M: AuthMethod,
    I: Identity,
{
    method.ready()?;
    let ai = method.server(rd, wr)?;
    if ai.cuid == "none" {
        return Err("rexexec by none disallowed".into());
    }
    auth_chuid(&ai, None, id).map_err(|e| format!("auth_chuid: {e}"))?;
    read_command(rd)
}

/// One rexexec call: an unready method refuses before the call is opened.
pub fn rexexec_serve<M, I, R, W>(
    method: &mut M,
    open_call: impl FnOnce() -> Result<(R, W), String>,
    id: &mut I,
    run: impl FnOnce(&str) -> i32,
    stderr: &mut dyn Write,
) -> i32
where
    M: AuthMethod,
    I: Identity,
    R: Read,
    W: Write,
{
    if let Err(e) = method.ready() {
        let _ = writeln!(stderr, "rexexec: {e}");
        return 1;
    }
    let (mut rd, mut wr) = match open_call() {
        Ok(pair) => pair,
        Err(e) => {
            let _ = writeln!(stderr, "rexexec: {e}");
            return 1;
        }
    };
    match rexexec_login(&mut rd, &mut wr, method, id) {
        Ok(cmd) => run(&cmd),
        Err(e) => {
            let _ = writeln!(stderr, "rexexec: {e}");
            1
        }
    }
}

/// `rexexec [netdir]`: run by listen with the call on fds 0 and 1; it
/// never listens itself.  Until mesh authentication exists it refuses
/// every call without reading from it.
pub fn cmd_rexexec(args: &[String], stderr: &mut dyn Write) -> i32 {
    if let Err(e) = Args::parse(args, "") {
        let _ = writeln!(stderr, "rexexec: {e}");
        return 2;
    }
    rexexec_serve(&mut MeshPending, call_pair, &mut LiveIdentity, run_rc, stderr)
}

fn run_rc(cmd: &str) -> i32 {
    match std::process::Command::new("/bin/rc").arg("-lc").arg(cmd).env("service", "rx").status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("rexexec: can't exec rc: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_cmdlib::auth::mock::RecordingIdentity;
    use std::net::TcpListener;

    /// A stand-in for the future mesh method: the peer is whoever it says.
    struct Trusting(&'static str);

    impl AuthMethod for Trusting {
        fn ready(&self) -> Result<(), String> {
            Ok(())
        }
        fn server(&mut self, _rd: &mut dyn Read, _wr: &mut dyn Write) -> Result<AuthInfo, String> {
            let cuid = self.0.to_string();
            Ok(AuthInfo {
                cap: format!("glenda@{cuid}@key"),
                cuid,
                suid: "glenda".into(),
                secret: vec![],
            })
        }
        fn client(&mut self, _rd: &mut dyn Read, _wr: &mut dyn Write) -> Result<(), String> {
            Ok(())
        }
    }

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn rexexec_refuses_every_call_without_reading_or_running() {
        // Unauthenticated, and a p9any/p9sk1 client opening (legacy ticket auth).
        for peer in [&b"rm -rf /\0"[..], &b"p9sk1 dom\0echo hi\0"[..], &b"v.2 p9sk1@dom\0"[..]] {
            let mut id = RecordingIdentity::default();
            let (mut opened, mut ran) = (false, false);
            let mut stderr = Vec::new();
            let status = rexexec_serve(
                &mut MeshPending,
                || {
                    opened = true;
                    Ok((peer, Vec::new()))
                },
                &mut id,
                |_| {
                    ran = true;
                    0
                },
                &mut stderr,
            );
            assert_eq!(status, 1);
            assert!(!opened && !ran, "the call is never opened and nothing runs");
            assert!(id.caps.is_empty() && id.namespaces.is_empty());
            assert_eq!(String::from_utf8(stderr).unwrap(), format!("rexexec: {MESH_REQUIRED}\n"));

            let mut rd = peer;
            let mut out = Vec::new();
            let err = rexexec_login(&mut rd, &mut out, &mut MeshPending, &mut id).unwrap_err();
            assert_eq!(err, MESH_REQUIRED);
            assert_eq!(rd, peer, "the command is never read");
            assert!(out.is_empty() && id.caps.is_empty());
        }
    }

    #[test]
    fn cmd_rexexec_fails_closed() {
        let mut stderr = Vec::new();
        assert_eq!(cmd_rexexec(&[], &mut stderr), 1);
        assert!(String::from_utf8(stderr).unwrap().contains("needs mesh authentication"));
    }

    #[test]
    fn rx_refuses_without_dialing() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let mut stderr = Vec::new();
        let status =
            cmd_rx(&args(&[&addr, "echo", "hi"]), &mut &b""[..], &mut Vec::new(), &mut stderr);
        assert_eq!(status, 1);
        assert_eq!(String::from_utf8(stderr).unwrap(), format!("rx: {MESH_REQUIRED}\n"));
        assert_eq!(
            l.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "rx never dialed"
        );
    }

    #[test]
    fn rexexec_seam_refuses_none_and_runs_as_the_authenticated_user() {
        let mut id = RecordingIdentity::default();
        let err =
            rexexec_login(&mut &b"echo hi\0"[..], &mut Vec::new(), &mut Trusting("none"), &mut id)
                .unwrap_err();
        assert_eq!(err, "rexexec by none disallowed");
        assert!(id.caps.is_empty());

        let mut ran = String::new();
        let status = rexexec_serve(
            &mut Trusting("norbert"),
            || Ok((&b"echo ok\0"[..], Vec::new())),
            &mut id,
            |cmd| {
                ran = cmd.to_string();
                0
            },
            &mut Vec::new(),
        );
        assert_eq!((status, ran.as_str()), (0, "echo ok"));
        assert_eq!(id.caps, ["glenda@norbert@key"]);
        assert_eq!(id.namespaces, [("norbert".to_string(), None)]);
    }

    #[test]
    fn rexexec_commands_end_at_nul() {
        assert_eq!(command_from(b"echo hi\0trailing").as_deref(), Some("echo hi"));
        assert_eq!(command_from(b"no terminator"), None);
        assert_eq!(read_command(&mut &b"echo hi\0rest"[..]).unwrap(), "echo hi");
        assert!(read_command(&mut &b"no nul"[..]).is_err());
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
