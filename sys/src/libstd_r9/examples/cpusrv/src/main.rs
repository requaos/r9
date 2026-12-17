//! `cpusrv` — the mesh cpu daemon — and `cpu`, its client.
//!
//! `cpusrv serve ...` accepts connections and runs each as `cpusrv session
//! ...` with the call on fds 0 and 1 (the form `listen` can run too).  A
//! session is [`cpusrv::session`]: the handshake, the sealed clone, then
//! Harvey's `remoteside` inside the channel, or an export for `import`.
//! `cpu -h host [-c cmd]` is [`cpusrv::client`]; `import` is
//! [`cpusrv::import`].

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::process::ExitCode;

use cpusrv::session::SessionConfig;

mod certified;

fn usage(program: &str) {
    eprintln!(
        "usage:
  {program} serve-v2 addr=<ip:port> dom=<name> service=cpu|import user=<name> uid=<u64>
               profile=<name> rpc=<path> publication=<directory> receipt=<path>
               witness=<public hex> node_digest=<public hex> epoch_floor=<u16> [root=<tree>]
  {program} serve [addr=<host:port>] dom=<name> [factotum_rpc=<path>]
               [max_msize=<u32>] [required_groups=<0x...|dec>] [epoch=<u16>]
               [crl=<path>] [ca=<64hex>] [crl_poll=<secs>]
               [import_groups=<0x...|dec>] [export_patterns=<file>]
               (addr defaults to 0.0.0.0:17010, the cpu port; the CRL to
               /n/dom/<dom>/revoked.roar, its authority to factotum's mesh_ca;
               a caller needs a row in factotum's mesh_users directory;
               without import_groups= nothing is exported)
  {program} session dom=<name> [the same options]   (the call on fds 0 and 1)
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

fn parse_number(s: &str) -> Result<u64, String> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| format!("{s}: not a number")),
        None => s.parse().map_err(|_| format!("{s}: not a number")),
    }
}

fn config(args: &[String]) -> Result<SessionConfig, String> {
    Ok(SessionConfig {
        domain: arg(args, "dom").ok_or("missing dom=")?.to_string(),
        max_msize: match arg(args, "max_msize") {
            Some(v) => v.parse::<u32>().map_err(|_| "bad max_msize".to_string())?,
            None => 1_048_576,
        },
        required_groups: match arg(args, "required_groups") {
            Some(v) => parse_number(v)?,
            None => 0,
        },
        import_groups: match arg(args, "import_groups") {
            Some(v) => parse_number(v)?,
            None => 0,
        },
        export_patterns: arg(args, "export_patterns").map(str::to_string),
        epoch: match arg(args, "epoch") {
            Some(v) => v.parse::<u16>().map_err(|_| "bad epoch".to_string())?,
            None => 1,
        },
        crl_poll: match arg(args, "crl_poll") {
            Some(v) => std::time::Duration::from_secs(
                v.parse::<u64>().map_err(|_| "bad crl_poll".to_string())?.max(1),
            ),
            None => std::time::Duration::from_secs(10),
        },
    })
}

/// The domain CRL: `crl=` (or `/n/dom/<dom>/revoked.roar`), verified by
/// `ca=` or by the `mesh_ca` key in factotum's `ctl` beside its rpc.
fn domain_crl(args: &[String], dom: &str) -> Result<meshsession::LiveCrl, String> {
    use meshsession::crl::{authority_from_ctl, crl_path, hex32};
    let authority = match arg(args, "ca") {
        Some(hex) => crypto::cert::InlineAuthorityDir {
            root_kid: 1,
            root_ed25519_pub: hex32(hex).ok_or("ca= is not 64 hex digits")?,
            delegated: None,
        },
        None => {
            let rpc = arg(args, "factotum_rpc").unwrap_or(meshsession::FACTOTUM_RPC);
            let ctl = format!("{}/ctl", rpc.rsplit_once('/').map(|(d, _)| d).unwrap_or("."));
            let text = std::fs::read_to_string(&ctl).map_err(|e| format!("{ctl}: {e}"))?;
            authority_from_ctl(&text, dom)
                .ok_or_else(|| format!("no mesh_ca key for dom {dom} in {ctl}; give ca="))?
        }
    };
    let path = arg(args, "crl").map(str::to_string).unwrap_or_else(|| crl_path(dom));
    Ok(meshsession::LiveCrl::open(path, dom, authority))
}

fn main() -> ExitCode {
    let mut argv = std::env::args();
    let invoked = argv.next().unwrap_or_default();
    let name = basename(&invoked).to_string();
    let args: Vec<String> = argv.collect();
    let result = match (args.first().map(String::as_str), cpusrv::program(&name)) {
        (Some("serve-v2"), Some(cpusrv::Program::Server)) => serve(&invoked, &args[1..], true),
        (Some("session-v2"), Some(cpusrv::Program::Server)) => certified::session(&args[1..]),
        (Some("serve"), _) => serve(&invoked, &args[1..], false),
        (Some("session"), _) => session(&args[1..]),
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
fn serve(invoked: &str, args: &[String], certified: bool) -> Result<i32, String> {
    use std::net::TcpListener;
    use std::process::{Command, Stdio};

    let addr = if certified {
        certified::preflight(args)?;
        arg(args, "addr").ok_or("serve-v2 requires an explicit addr")?
    } else {
        let cfg = config(args)?;
        if let Err(e) = domain_crl(args, &cfg.domain).and_then(|crl| crl.fresh()) {
            eprintln!("cpusrv: {e}: new sessions are refused until the CRL is fresh");
        }
        arg(args, "addr").unwrap_or("0.0.0.0:17010")
    };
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
        if certified && active.load(std::sync::atomic::Ordering::Acquire) >= 32 {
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
            .arg(if certified { "session-v2" } else { "session" })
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

#[cfg(target_os = "r9")]
fn session(args: &[String]) -> Result<i32, String> {
    use std::sync::Arc;

    use meshsession::{FileRpc, ServerFactotum};

    let cfg = config(args)?;
    let crl = Arc::new(domain_crl(args, &cfg.domain).map_err(|e| format!("cpusrv: {e}"))?);
    cpusrv::namespace_spawn::enter_isolated_session().map_err(|e| format!("cpusrv: rfork: {e}"))?;
    let rpc_path = arg(args, "factotum_rpc").unwrap_or(meshsession::FACTOTUM_RPC);
    let mut factotum = ServerFactotum::new(FileRpc::open(rpc_path)?);
    let (r, w) = r9_cmdlib::auth::live::call_pair()?;
    // A revoked caller's shell has its hangup note; the call goes with the process.
    let close: cpusrv::pump::Hangup = Arc::new(|| {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(2));
            eprintln!("cpusrv: session revoked; hanging up");
            std::process::exit(1);
        });
    });
    let conn = cpusrv::session::Duplex { r: Box::new(r), w: Box::new(w), close: Some(close) };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut os = cpusrv::session::live::LiveSession::default();
    let mut running = cpusrv::session::start_session(conn, &mut factotum, &cfg, crl, &mut os, now)
        .map_err(|e| format!("cpusrv: {e}"))?;
    eprintln!("cpusrv: session for {} runs {:?}", running.user, running.argv);
    running.shell.wait().map_err(|e| format!("cpusrv: {e}"))
}

#[cfg(not(target_os = "r9"))]
fn session(args: &[String]) -> Result<i32, String> {
    config(args)?;
    Err("cpusrv: a session runs on r9 (it mounts /mnt/term)".into())
}
