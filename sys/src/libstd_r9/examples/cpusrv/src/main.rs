//! `cpusrv` — the mesh cpu daemon — and `cpu`, its client.
//!
//! `cpusrv serve ...` accepts connections and runs each as `cpusrv session
//! ...` with the call on fds 0 and 1 (the form `listen` can run too). A
//! session is certified against the local protected Factotum profile and the
//! published RBAC/CRL snapshot: the handshake, the sealed clone, then
//! Harvey's `remoteside` inside the channel, or an export for `import`.
//! `cpu -h host [-c cmd]` is [`cpusrv::client`]; `import` is
//! [`cpusrv::import`].

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::process::ExitCode;

mod certified;

fn usage(program: &str) {
    eprintln!(
        "usage:
  {program} serve addr=<ip:port> dom=<name> service=cpu|import user=<name> uid=<u64>
               profile=<name> rpc=<path> publication=<directory> receipt=<path>
               witness=<public hex> node_digest=<public hex> epoch_floor=<u16> [root=<tree>]
  {program} session <the same options>   (the call on fds 0 and 1)
  {}
  {}",
        cpusrv::client::USAGE,
        cpusrv::import::USAGE
    );
}

fn basename(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().find_map(|a| a.strip_prefix(&format!("{name}=")))
}

fn main() -> ExitCode {
    let mut argv = std::env::args();
    let invoked = argv.next().unwrap_or_default();
    let name = basename(&invoked).to_string();
    let args: Vec<String> = argv.collect();
    let result = match (args.first().map(String::as_str), cpusrv::program(&name)) {
        (Some("serve"), _) => serve(&invoked, &args[1..]),
        (Some("session"), _) => certified::session(&args[1..]),
        (Some("seat"), _) => seat(&args[1..]),
        (_, Some(cpusrv::Program::Client)) => client(&args),
        (_, Some(cpusrv::Program::Import)) => import(&invoked, &args),
        _ => {
            usage(&name);
            return ExitCode::from(1);
        }
    };
    match result {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}

/// `cpusrv seat <user> <program> [args...]`: become `<user>` and run the
/// program.  The certified server refuses the hostowner account, so a node's
/// activation seats it as the domain's service account first: the hostowner
/// mints a capability from itself to `<user>` (`#¤/caphash`, `#¤/capuse`), the
/// same exchange `auth_chuid` performs, then the program runs as that user.
#[cfg(target_os = "r9")]
fn seat(args: &[String]) -> Result<i32, String> {
    use std::io::{Read, Write};
    let (user, program, rest) = match args {
        [user, program, rest @ ..] => (user.as_str(), program.as_str(), rest),
        _ => return Err("usage: seat <user> <program> [args...]".into()),
    };
    if user.is_empty()
        || matches!(user, "none" | "root" | "." | "..")
        || user.contains('/')
        || user.contains('\0')
    {
        return Err("seat: invalid user".into());
    }
    let current = std::fs::read_to_string("#c/user").map_err(|e| format!("#c/user: {e}"))?;
    let current = current.trim().to_string();
    if current != user {
        let mut rand = [0u8; 20];
        let mut rng = std::fs::File::open("#c/urandom")
            .or_else(|_| std::fs::File::open("/dev/urandom"))
            .map_err(|e| format!("urandom: {e}"))?;
        rng.read_exact(&mut rand).map_err(|e| format!("urandom: {e}"))?;
        let (cap, hash) = factotum::cap::mkcap_with_random(&current, user, &rand);
        let write = |path: &str, data: &[u8]| -> Result<(), String> {
            std::fs::OpenOptions::new()
                .write(true)
                .open(path)
                .and_then(|mut f| f.write_all(data))
                .map_err(|e| format!("{path}: {e}"))
        };
        write("#¤/caphash", &hash)?;
        write("#¤/capuse", cap.as_bytes())?;
        let after = std::fs::read_to_string("#c/user").map_err(|e| format!("#c/user: {e}"))?;
        if after.trim() != user {
            return Err(format!("seat: became {:?}, not {user}", after.trim()));
        }
    }
    let status = std::process::Command::new(program)
        .args(rest)
        .status()
        .map_err(|e| format!("seat: {program}: {e}"))?;
    Ok(status.code().unwrap_or(1))
}

#[cfg(not(target_os = "r9"))]
fn seat(_args: &[String]) -> Result<i32, String> {
    Err("seat runs on r9".into())
}

#[cfg(target_os = "r9")]
fn client(args: &[String]) -> Result<i32, String> {
    let opts = cpusrv::client::parse_args(args)?;
    cpusrv::client::run(&opts, &mut cpusrv::client::live::LiveClient::default())
}

#[cfg(not(target_os = "r9"))]
fn client(args: &[String]) -> Result<i32, String> {
    cpusrv::client::parse_args(args)?;
    Err("cpu: the client runs on r9 (it mounts the terminal's namespace)".into())
}

#[cfg(target_os = "r9")]
fn import(invoked: &str, args: &[String]) -> Result<i32, String> {
    use cpusrv::import::{RELAY, live, parse_args, run};
    let (relay, args) = match args.split_first() {
        Some((first, rest)) if first == RELAY => (true, rest),
        _ => (false, args),
    };
    let opts = parse_args(args)?;
    let exe = if invoked.contains('/') { invoked.to_string() } else { format!("/bin/{invoked}") };
    let mut os = live::LiveImport { exe: exe.into(), args: args.to_vec() };
    if relay {
        return live::run_relay(&opts, &mut os);
    }
    run(&opts, &mut os).map(|()| 0)
}

#[cfg(not(target_os = "r9"))]
fn import(_invoked: &str, args: &[String]) -> Result<i32, String> {
    cpusrv::import::parse_args(args)?;
    Err("import: mounting is an r9 target's".into())
}

/// The call as two files, for a session's 0 and 1.
fn call_files(conn: &std::net::TcpStream) -> std::io::Result<(std::fs::File, std::fs::File)> {
    use std::os::fd::AsFd;
    let a = std::fs::File::from(conn.as_fd().try_clone_to_owned()?);
    let b = std::fs::File::from(conn.as_fd().try_clone_to_owned()?);
    Ok((a, b))
}

/// The daemon: one `cpusrv session` per connection, the call on its 0 and 1.
fn serve(invoked: &str, args: &[String]) -> Result<i32, String> {
    use std::net::TcpListener;
    use std::process::{Command, Stdio};

    certified::preflight(args)?;
    let addr = arg(args, "addr").ok_or("serve requires an explicit addr")?;
    let exe = if invoked.contains('/') { invoked.to_string() } else { format!("/bin/{invoked}") };
    let listener = TcpListener::bind(addr).map_err(|e| format!("cpusrv: bind {addr}: {e}"))?;
    println!("cpusrv: listening on {addr}");
    let forward: Vec<String> = args.iter().filter(|a| !a.starts_with("addr=")).cloned().collect();
    let active = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for stream in listener.incoming() {
        let conn = match stream {
            Ok(conn) => conn,
            Err(e) => {
                eprintln!("cpusrv: accept: {e}");
                continue;
            }
        };
        if active.load(std::sync::atomic::Ordering::Acquire) >= 32 {
            continue;
        }
        let (call_in, call_out) = match call_files(&conn) {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("cpusrv: {e}");
                continue;
            }
        };
        drop(conn);
        match Command::new(&exe)
            .arg("session")
            .args(&forward)
            .stdin(Stdio::from(call_in))
            .stdout(Stdio::from(call_out))
            .spawn()
        {
            Ok(mut child) => {
                let active = active.clone();
                active.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                std::thread::spawn(move || {
                    let _ = child.wait();
                    active.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                });
            }
            Err(e) => eprintln!("cpusrv: session: {e}"),
        }
    }
    Ok(0)
}
