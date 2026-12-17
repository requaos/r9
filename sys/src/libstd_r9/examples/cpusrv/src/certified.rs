//! The certified listener never imports static keys. One protected RPC per connection.

use cpusrv::admission::{Service, listener::Profile};
use crypto::identity::{Domain, Uid};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn parse(args: &[String]) -> Result<(Profile, PathBuf), String> {
    let mut fields = BTreeMap::new();
    for arg in args {
        let (name, value) = arg.split_once('=').ok_or("expected name=value")?;
        if value.is_empty() || fields.insert(name, value).is_some() {
            return Err(format!("invalid or repeated {name}"));
        }
    }
    if let Some(addr) = fields.remove("addr") {
        let address =
            addr.parse::<std::net::SocketAddr>().map_err(|_| "serve-v2 needs a numeric IP:port")?;
        if address.port() == 0 {
            return Err("invalid port".into());
        }
    }
    let root = fields.remove("root").map(str::to_owned);
    let mut get = |name: &str| fields.remove(name).ok_or_else(|| format!("missing {name}"));
    let path = |value: &str| {
        let p = PathBuf::from(value);
        if !p.is_absolute() || p.components().any(|x| x == std::path::Component::ParentDir) {
            return Err("absolute path required");
        }
        Ok(p)
    };
    let hex = |value: &str| {
        if !value.is_ascii() {
            return Err("invalid public pin");
        }
        meshsession::crl::hex32(value).filter(|v| *v != [0; 32]).ok_or("invalid public pin")
    };
    let rpc = path(get("rpc")?)?;
    let profile = Profile {
        service: match get("service")? {
            "cpu" => Service::Cpu,
            "import" => Service::Import,
            _ => return Err("invalid service".into()),
        },
        user: get("user")?.into(),
        uid: get("uid")?.parse::<Uid>().map_err(|_| "invalid uid")?,
        epoch_floor: get("epoch_floor")?.parse().map_err(|_| "invalid epoch_floor")?,
        publication: path(get("publication")?)?,
        receipt: path(get("receipt")?)?,
        witness_key: hex(get("witness")?)?,
        node_digest: hex(get("node_digest")?)?,
        domain: Domain::from_name(get("dom")?),
        name: get("profile")?.into(),
        export_root: root,
    };
    if !fields.is_empty() {
        return Err("unknown v2 configuration field".into());
    }
    Ok((profile, rpc))
}

#[cfg(not(target_os = "r9"))]
pub fn preflight(args: &[String]) -> Result<(), String> {
    parse(args)?;
    Err("serve-v2 requires the isolated r9 service namespace".into())
}
#[cfg(not(target_os = "r9"))]
pub fn session(args: &[String]) -> Result<i32, String> {
    preflight(args)?;
    unreachable!()
}

#[cfg(target_os = "r9")]
fn configured(args: &[String]) -> Result<(Profile, std::fs::File), String> {
    use cpusrv::session::{SessionOs, live::LiveSession};
    let (profile, rpc) = parse(args)?;
    let user = LiveSession::default().current_user();
    let host =
        std::fs::read_to_string("#c/hostowner").map_err(|_| "cannot establish host owner")?;
    if host.trim().is_empty() || user == host.trim() {
        return Err("run serve-v2 under a dedicated non-hostowner account".into());
    }
    profile.preflight(&user)?;
    let agent = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(rpc)
        .map_err(|_| "protected agent unavailable")?;
    Ok((profile, agent))
}

#[cfg(target_os = "r9")]
pub fn preflight(args: &[String]) -> Result<(), String> {
    use std::io::{Read, Write};
    let (profile, mut agent) = configured(args)?;
    let request = format!("start2 proto=noise_ik role=server profile={}", profile.name);
    let mut reply = [0; 64];
    if agent.write(request.as_bytes()).map_err(|_| "agent probe failed")? != request.len()
        || agent.read(&mut reply).map_err(|_| "agent not ready")? != 2
        || &reply[..2] != b"ok"
    {
        return Err("v2 agent not ready".into());
    }
    Ok(())
}

#[cfg(target_os = "r9")]
pub fn session(args: &[String]) -> Result<i32, String> {
    use cpusrv::session::{Duplex, live::LiveSession};
    use std::{sync::Arc, time::Duration};
    cpusrv::namespace_spawn::enter_isolated_session().map_err(|_| "session isolation failed")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if rx.recv_timeout(Duration::from_secs(60)).is_err() {
            std::process::exit(1);
        }
    });
    let (profile, agent) = configured(args)?;
    let rpc = meshsession::segmented::file_rpc(agent, 4096)?;
    let (r, w) = r9_cmdlib::auth::live::call_pair()?;
    let close: cpusrv::pump::Hangup = Arc::new(|| {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(2));
            std::process::exit(1);
        });
    });
    let mut io = Duplex { r: Box::new(r), w: Box::new(w), close: Some(close) };
    let accepted = profile.accept(&mut io, rpc)?;
    let mut running = accepted.start(io, &mut LiveSession::default())?;
    tx.send(()).map_err(|_| "startup deadline")?;
    running.shell.wait()
}
