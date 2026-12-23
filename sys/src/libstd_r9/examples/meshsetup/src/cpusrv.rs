//! cpusrv readiness probe and idempotent launch seam.

#![forbid(unsafe_code)]

use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::CPU_ACCESS_GROUP;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CpusrvSpec {
    pub program: String,
    pub dom: String,
    pub endpoint: String,
    pub port: u16,
    pub addr: String,
    pub rpc: String,
    pub required_groups: u64,
}

impl CpusrvSpec {
    pub fn for_state(dom: &str, endpoint: &str, port: u16, program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            dom: dom.to_string(),
            endpoint: endpoint.to_string(),
            port,
            addr: format!("0.0.0.0:{port}"),
            rpc: "/mnt/factotum/rpc".to_string(),
            required_groups: CPU_ACCESS_GROUP,
        }
    }

    pub fn args(&self) -> Vec<String> {
        vec![
            "serve".to_string(),
            format!("addr={}", self.addr),
            format!("dom={}", self.dom),
            format!("factotum_rpc={}", self.rpc),
            format!("required_groups=0x{:x}", self.required_groups),
        ]
    }
}

/// Host-testable cpusrv control: probe readiness, start when absent.
pub trait CpusrvControl {
    fn ready(&mut self, spec: &CpusrvSpec) -> Result<bool, String>;
    fn start(&mut self, spec: &CpusrvSpec) -> Result<(), String>;
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CpusrvOutcome {
    AlreadyReady,
    Started,
}

/// Live cpusrv: probes `/net/tcp/*/local` (or a loopback connect on host),
/// and spawns `/bin/cpusrv serve ...` only when the port is not bound.
pub struct LiveCpusrv {
    pub program: String,
}

impl Default for LiveCpusrv {
    fn default() -> Self {
        Self { program: "/bin/cpusrv".to_string() }
    }
}

impl LiveCpusrv {
    pub fn new() -> Self {
        Self::default()
    }

    fn port_bound_in_net(port: u16) -> Option<bool> {
        let entries = fs::read_dir("/net/tcp").ok()?;
        for entry in entries.flatten() {
            let path = entry.path().join("local");
            let Ok(text) = fs::read_to_string(&path) else { continue };
            for line in text.lines() {
                let line = line.trim();
                let Some((_, bound)) = line.rsplit_once('!') else { continue };
                if bound.parse::<u16>().ok() == Some(port) {
                    return Some(true);
                }
            }
        }
        Some(false)
    }
}

impl CpusrvControl for LiveCpusrv {
    fn ready(&mut self, spec: &CpusrvSpec) -> Result<bool, String> {
        if let Some(bound) = Self::port_bound_in_net(spec.port) {
            return Ok(bound);
        }
        let host = if spec.endpoint.is_empty() || spec.endpoint == "0.0.0.0" {
            "127.0.0.1"
        } else {
            spec.endpoint.as_str()
        };
        let addr: SocketAddr = format!("{host}:{}", spec.port)
            .parse()
            .map_err(|_| format!("invalid endpoint {}:{}", spec.endpoint, spec.port))?;
        Ok(TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok())
    }

    fn start(&mut self, spec: &CpusrvSpec) -> Result<(), String> {
        if !Path::new(&spec.program).exists() {
            return Err(format!("{}: cpusrv binary not found", spec.program));
        }
        let mut command = Command::new(&spec.program);
        command.args(spec.args()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        command.spawn().map(|_child| ()).map_err(|e| format!("spawn {}: {e}", spec.program))
    }
}

/// Ensure cpusrv is ready; start it at most once. A host test injects its
/// own [`CpusrvControl`] to observe the no-duplicate-start behavior.
pub fn ensure_cpusrv(
    spec: &CpusrvSpec,
    control: &mut dyn CpusrvControl,
) -> Result<CpusrvOutcome, String> {
    if control.ready(spec)? {
        return Ok(CpusrvOutcome::AlreadyReady);
    }
    control.start(spec)?;
    for attempt in 0..50 {
        if control.ready(spec)? {
            return Ok(CpusrvOutcome::Started);
        }
        if attempt < 49 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Err(format!(
        "cpusrv did not become ready on {}:{} for dom {}",
        spec.endpoint, spec.port, spec.dom
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        ready: bool,
        starts: usize,
        last: Option<CpusrvSpec>,
    }

    impl CpusrvControl for Fake {
        fn ready(&mut self, _spec: &CpusrvSpec) -> Result<bool, String> {
            Ok(self.ready)
        }
        fn start(&mut self, spec: &CpusrvSpec) -> Result<(), String> {
            self.starts += 1;
            self.ready = true;
            self.last = Some(spec.clone());
            Ok(())
        }
    }

    #[test]
    fn ensure_starts_once_and_never_duplicates() {
        let spec = CpusrvSpec::for_state("glenda.r9", "10.0.0.24", 17010, "/bin/cpusrv");
        let mut fake = Fake { ready: false, starts: 0, last: None };
        assert_eq!(ensure_cpusrv(&spec, &mut fake).unwrap(), CpusrvOutcome::Started);
        assert_eq!(fake.starts, 1);
        assert_eq!(fake.last.as_ref().unwrap().dom, "glenda.r9");
        assert_eq!(fake.last.as_ref().unwrap().required_groups, CPU_ACCESS_GROUP);
        assert_eq!(ensure_cpusrv(&spec, &mut fake).unwrap(), CpusrvOutcome::AlreadyReady);
        assert_eq!(fake.starts, 1);
        assert_eq!(
            spec.args(),
            [
                "serve",
                "addr=0.0.0.0:17010",
                "dom=glenda.r9",
                "factotum_rpc=/mnt/factotum/rpc",
                "required_groups=0x1"
            ]
        );
    }
}
