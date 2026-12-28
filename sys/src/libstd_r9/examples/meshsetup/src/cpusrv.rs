//! cpusrv/rexec readiness probe and canonical launch specification.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::path::{Component, Path};
use std::process::{Command, Stdio};
use std::time::Duration;

use crypto::identity::Uid;

use crate::state::{
    DEFAULT_FACTOTUM_RPC, DEFAULT_SERVICE_PROFILE, LoadedState, publication_dir, receipt_path,
    validate_domain, validate_name,
};

pub const REXEC_PORT: u16 = 17009;
pub const REXEC_SERVICE: &str = "rexec";

const CPUSRV_FIELDS: [&str; 13] = [
    "addr",
    "dom",
    "service",
    "user",
    "uid",
    "profile",
    "rpc",
    "publication",
    "receipt",
    "witness",
    "node_digest",
    "epoch_floor",
    "root",
];

const REXEC_FIELDS: [&str; 11] = [
    "dom",
    "service",
    "user",
    "uid",
    "profile",
    "rpc",
    "publication",
    "receipt",
    "witness",
    "node_digest",
    "epoch_floor",
];

fn parse_fields<'a>(
    args: &'a [String],
    allowed: &[&str],
) -> Result<BTreeMap<String, &'a str>, String> {
    let mut fields = BTreeMap::new();
    for arg in args {
        let Some((name, value)) = arg.split_once('=') else {
            return Err(format!("positional configuration argument {arg:?} is not accepted"));
        };
        if !allowed.contains(&name) {
            return Err(format!("legacy or unknown configuration field {name}"));
        }
        if value.is_empty() {
            return Err(format!("empty configuration field {name}"));
        }
        if fields.insert(name.to_string(), value).is_some() {
            return Err(format!("repeated configuration field {name}"));
        }
    }
    Ok(fields)
}

fn take_required<'a>(
    fields: &mut BTreeMap<String, &'a str>,
    name: &str,
) -> Result<&'a str, String> {
    fields.remove(name).ok_or_else(|| format!("missing {name}"))
}

fn valid_absolute_path(value: &str) -> bool {
    let path = Path::new(value);
    path.is_absolute()
        && !value.contains('\0')
        && !path.components().any(|component| matches!(component, Component::ParentDir))
}

fn valid_root_path(value: &str) -> bool {
    valid_absolute_path(value)
        && value != "/"
        && Path::new(value).components().all(|component| {
            matches!(component, Component::RootDir | Component::Normal(_))
        })
}

fn valid_hex32(value: &str) -> bool {
    value.len() == 64
        && value.bytes().all(|b| b.is_ascii_hexdigit())
        && !value.bytes().all(|b| b == b'0')
}

fn valid_profile(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn validate_service_fields(
    service: &str,
    dom: &str,
    user: &str,
    uid: u64,
    profile: &str,
    rpc: &str,
    publication: &str,
    receipt: &str,
    witness: &str,
    node_digest: &str,
    epoch_floor: u16,
    root: Option<&str>,
) -> Result<(), String> {
    validate_domain(dom)?;
    validate_name(user)?;
    if matches!(user, "" | "none" | "root") {
        return Err("a dedicated mapped service account is required".to_string());
    }
    Uid::new(uid).map_err(|_| "invalid uid".to_string())?;
    if !valid_profile(profile) {
        return Err("invalid profile".to_string());
    }
    if !valid_absolute_path(rpc) {
        return Err("rpc requires an absolute path".to_string());
    }
    if !valid_absolute_path(publication) || !valid_absolute_path(receipt) {
        return Err("publication and receipt require absolute paths".to_string());
    }
    if !valid_hex32(witness) || !valid_hex32(node_digest) {
        return Err("witness and node_digest require 64 nonzero hex digits".to_string());
    }
    if epoch_floor == 0 {
        return Err("epoch_floor must be nonzero".to_string());
    }
    match (service, root) {
        ("cpu", None) => {}
        ("import", Some(path)) if valid_root_path(path) => {}
        ("import", Some(_)) => return Err("invalid import root".to_string()),
        ("import", None) => return Err("import requires root".to_string()),
        ("rexec", None) => {}
        ("rexec", Some(_)) => return Err("rexec does not accept root".to_string()),
        _ => return Err(format!("invalid service {service}")),
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CpusrvSpec {
    pub program: String,
    pub dom: String,
    pub endpoint: String,
    pub port: u16,
    pub addr: String,
    pub service: String,
    pub user: String,
    pub uid: u64,
    pub profile: String,
    pub rpc: String,
    pub publication: String,
    pub receipt: String,
    pub witness: String,
    pub node_digest: String,
    pub epoch_floor: u16,
    pub root: Option<String>,
}

impl CpusrvSpec {
    pub fn for_loaded_state(state: &LoadedState, program: impl Into<String>) -> Result<Self, String> {
        let spec = Self {
            program: program.into(),
            dom: state.meta.domain.clone(),
            endpoint: state.meta.endpoint.clone(),
            port: state.meta.port,
            addr: format!("0.0.0.0:{}", state.meta.port),
            service: "cpu".to_string(),
            user: state.meta.user.clone(),
            uid: state.meta.uid,
            profile: DEFAULT_SERVICE_PROFILE.to_string(),
            rpc: DEFAULT_FACTOTUM_RPC.to_string(),
            publication: publication_dir(&state.meta.domain),
            receipt: receipt_path(&state.meta.domain),
            witness: state.witness_public_hex(),
            node_digest: state.node_digest_hex(),
            epoch_floor: state.epoch_floor(),
            root: None,
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn parse_args(args: &[String]) -> Result<Self, String> {
        let (subcommand, rest) =
            args.split_first().ok_or_else(|| "missing serve subcommand".to_string())?;
        if subcommand != "serve" {
            return Err(format!("invalid cpusrv subcommand {subcommand}"));
        }
        let mut fields = parse_fields(rest, &CPUSRV_FIELDS)?;
        let addr = take_required(&mut fields, "addr")?.to_string();
        let parsed_addr: SocketAddr =
            addr.parse().map_err(|_| "addr requires a numeric IP:port".to_string())?;
        if parsed_addr.port() == 0 {
            return Err("invalid addr port".to_string());
        }
        let root = fields.remove("root").map(str::to_string);
        let spec = Self {
            program: "/bin/cpusrv".to_string(),
            dom: take_required(&mut fields, "dom")?.to_string(),
            endpoint: parsed_addr.ip().to_string(),
            port: parsed_addr.port(),
            addr,
            service: take_required(&mut fields, "service")?.to_string(),
            user: take_required(&mut fields, "user")?.to_string(),
            uid: take_required(&mut fields, "uid")?
                .parse::<u64>()
                .map_err(|_| "invalid uid".to_string())?,
            profile: take_required(&mut fields, "profile")?.to_string(),
            rpc: take_required(&mut fields, "rpc")?.to_string(),
            publication: take_required(&mut fields, "publication")?.to_string(),
            receipt: take_required(&mut fields, "receipt")?.to_string(),
            witness: take_required(&mut fields, "witness")?.to_string(),
            node_digest: take_required(&mut fields, "node_digest")?.to_string(),
            epoch_floor: take_required(&mut fields, "epoch_floor")?
                .parse::<u16>()
                .map_err(|_| "invalid epoch_floor".to_string())?,
            root,
        };
        if !fields.is_empty() {
            return Err("unknown configuration field".to_string());
        }
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.addr.parse::<SocketAddr>().map_err(|_| "addr requires a numeric IP:port")?.port()
            == 0
        {
            return Err("invalid addr port".to_string());
        }
        if !matches!(self.service.as_str(), "cpu" | "import") {
            return Err(format!("invalid service {}", self.service));
        }
        validate_service_fields(
            &self.service,
            &self.dom,
            &self.user,
            self.uid,
            &self.profile,
            &self.rpc,
            &self.publication,
            &self.receipt,
            &self.witness,
            &self.node_digest,
            self.epoch_floor,
            self.root.as_deref(),
        )
    }

    pub fn args(&self) -> Vec<String> {
        let mut args = vec![
            "serve".to_string(),
            format!("addr={}", self.addr),
            format!("dom={}", self.dom),
            format!("service={}", self.service),
            format!("user={}", self.user),
            format!("uid={}", self.uid),
            format!("profile={}", self.profile),
            format!("rpc={}", self.rpc),
            format!("publication={}", self.publication),
            format!("receipt={}", self.receipt),
            format!("witness={}", self.witness),
            format!("node_digest={}", self.node_digest),
            format!("epoch_floor={}", self.epoch_floor),
        ];
        if let Some(root) = &self.root {
            args.push(format!("root={root}"));
        }
        args
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RexecSpec {
    pub enabled: bool,
    pub program: String,
    pub port: u16,
    pub dom: String,
    pub service: String,
    pub user: String,
    pub uid: u64,
    pub profile: String,
    pub rpc: String,
    pub publication: String,
    pub receipt: String,
    pub witness: String,
    pub node_digest: String,
    pub epoch_floor: u16,
}

impl RexecSpec {
    pub fn for_loaded_state(state: &LoadedState, program: impl Into<String>) -> Result<Self, String> {
        let spec = Self {
            enabled: false,
            program: program.into(),
            port: REXEC_PORT,
            dom: state.meta.domain.clone(),
            service: REXEC_SERVICE.to_string(),
            user: state.meta.user.clone(),
            uid: state.meta.uid,
            profile: DEFAULT_SERVICE_PROFILE.to_string(),
            rpc: DEFAULT_FACTOTUM_RPC.to_string(),
            publication: publication_dir(&state.meta.domain),
            receipt: receipt_path(&state.meta.domain),
            witness: state.witness_public_hex(),
            node_digest: state.node_digest_hex(),
            epoch_floor: state.epoch_floor(),
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn parse_args(args: &[String]) -> Result<Self, String> {
        let mut fields = parse_fields(args, &REXEC_FIELDS)?;
        let service =
            fields.remove("service").unwrap_or(REXEC_SERVICE).to_string();
        let spec = Self {
            enabled: true,
            program: "/bin/rexexec".to_string(),
            port: REXEC_PORT,
            dom: take_required(&mut fields, "dom")?.to_string(),
            service,
            user: take_required(&mut fields, "user")?.to_string(),
            uid: take_required(&mut fields, "uid")?
                .parse::<u64>()
                .map_err(|_| "invalid uid".to_string())?,
            profile: take_required(&mut fields, "profile")?.to_string(),
            rpc: take_required(&mut fields, "rpc")?.to_string(),
            publication: take_required(&mut fields, "publication")?.to_string(),
            receipt: take_required(&mut fields, "receipt")?.to_string(),
            witness: take_required(&mut fields, "witness")?.to_string(),
            node_digest: take_required(&mut fields, "node_digest")?.to_string(),
            epoch_floor: take_required(&mut fields, "epoch_floor")?
                .parse::<u16>()
                .map_err(|_| "invalid epoch_floor".to_string())?,
        };
        if !fields.is_empty() {
            return Err("unknown configuration field".to_string());
        }
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.service != REXEC_SERVICE {
            return Err("rexec requires service=rexec".to_string());
        }
        validate_service_fields(
            &self.service,
            &self.dom,
            &self.user,
            self.uid,
            &self.profile,
            &self.rpc,
            &self.publication,
            &self.receipt,
            &self.witness,
            &self.node_digest,
            self.epoch_floor,
            None,
        )
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn args(&self) -> Vec<String> {
        vec![
            format!("dom={}", self.dom),
            format!("service={}", self.service),
            format!("user={}", self.user),
            format!("uid={}", self.uid),
            format!("profile={}", self.profile),
            format!("rpc={}", self.rpc),
            format!("publication={}", self.publication),
            format!("receipt={}", self.receipt),
            format!("witness={}", self.witness),
            format!("node_digest={}", self.node_digest),
            format!("epoch_floor={}", self.epoch_floor),
        ]
    }

    pub fn provisioning_args(&self) -> Result<Option<Vec<String>>, String> {
        if !self.enabled {
            return Ok(None);
        }
        self.validate()?;
        Ok(Some(self.args()))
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
        spec.validate()?;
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
    spec.validate()?;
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

    fn canonical_spec() -> CpusrvSpec {
        CpusrvSpec {
            program: "/bin/cpusrv".to_string(),
            dom: "glenda.r9".to_string(),
            endpoint: "10.0.0.24".to_string(),
            port: 17010,
            addr: "0.0.0.0:17010".to_string(),
            service: "cpu".to_string(),
            user: "ada".to_string(),
            uid: 9_007_199_254_740_993,
            profile: "cpu".to_string(),
            rpc: "/mnt/factotum/rpc".to_string(),
            publication: "/n/dom/glenda.r9".to_string(),
            receipt: "/n/dom/glenda.r9/receipt".to_string(),
            witness: "11".repeat(32),
            node_digest: "22".repeat(32),
            epoch_floor: 1,
            root: None,
        }
    }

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
        let spec = canonical_spec();
        let mut fake = Fake { ready: false, starts: 0, last: None };
        assert_eq!(ensure_cpusrv(&spec, &mut fake).unwrap(), CpusrvOutcome::Started);
        assert_eq!(fake.starts, 1);
        assert_eq!(fake.last.as_ref().unwrap().dom, "glenda.r9");
        assert_eq!(ensure_cpusrv(&spec, &mut fake).unwrap(), CpusrvOutcome::AlreadyReady);
        assert_eq!(fake.starts, 1);
        assert_eq!(
            spec.args(),
            [
                "serve",
                "addr=0.0.0.0:17010",
                "dom=glenda.r9",
                "service=cpu",
                "user=ada",
                "uid=9007199254740993",
                "profile=cpu",
                "rpc=/mnt/factotum/rpc",
                "publication=/n/dom/glenda.r9",
                "receipt=/n/dom/glenda.r9/receipt",
                "witness=1111111111111111111111111111111111111111111111111111111111111111",
                "node_digest=2222222222222222222222222222222222222222222222222222222222222222",
                "epoch_floor=1",
            ]
        );
        let parsed = CpusrvSpec::parse_args(&spec.args()).unwrap();
        assert_eq!(parsed.args(), spec.args());
        assert_eq!(parsed.endpoint, "0.0.0.0");
        assert_eq!(parsed.uid, 9_007_199_254_740_993);
    }

    #[test]
    fn canonical_cpusrv_args_reject_stale_fields_and_accept_optional_root() {
        let spec = canonical_spec();
        let args = spec.args();
        for legacy in [
            "factotum_rpc=/mnt/factotum/rpc",
            "required_groups=0",
            "required_groups=0x1",
            "crl=/n/dom/glenda.r9/revoked.roar",
            "node=0123456789abcdef",
            "static_key=00",
            "groups_mask=0x1",
        ] {
            let mut bad: Vec<String> = args[1..].to_vec();
            bad.push(legacy.to_string());
            assert!(CpusrvSpec::parse_args(&[vec!["serve".to_string()], bad].concat()).is_err(), "{legacy}");
        }
        let positional =
            CpusrvSpec::parse_args(&[vec!["serve".to_string()], args[1..].to_vec(), vec!["/net".to_string()]].concat());
        assert!(positional.is_err());
        let duplicate = CpusrvSpec::parse_args(
            &[vec!["serve".to_string()], args[1..].to_vec(), vec!["dom=other.r9".to_string()]].concat(),
        );
        assert!(duplicate.is_err());

        let mut import = args[1..].to_vec();
        import.retain(|arg| !arg.starts_with("service="));
        import.push("service=import".to_string());
        import.push("root=/usr/ada".to_string());
        let parsed = CpusrvSpec::parse_args(&[vec!["serve".to_string()], import].concat()).unwrap();
        assert_eq!(parsed.service, "import");
        assert_eq!(parsed.root.as_deref(), Some("/usr/ada"));
        assert_eq!(parsed.args().last().unwrap(), "root=/usr/ada");

        let mut rooted_cpu = args.clone();
        rooted_cpu.push("root=/usr/ada".to_string());
        assert!(CpusrvSpec::parse_args(&rooted_cpu).is_err());

        let mut rexec_service = args.clone();
        rexec_service.retain(|arg| !arg.starts_with("service="));
        rexec_service.push("service=rexec".to_string());
        assert!(CpusrvSpec::parse_args(&rexec_service).is_err());
    }

    #[test]
    fn rexec_spec_is_disabled_by_default_and_has_no_addr_or_legacy_fields() {
        let mut spec = RexecSpec {
            enabled: false,
            program: "/bin/rexexec".to_string(),
            port: REXEC_PORT,
            dom: "glenda.r9".to_string(),
            service: REXEC_SERVICE.to_string(),
            user: "ada".to_string(),
            uid: 9_007_199_254_740_993,
            profile: "cpu".to_string(),
            rpc: "/mnt/factotum/rpc".to_string(),
            publication: "/n/dom/glenda.r9".to_string(),
            receipt: "/n/dom/glenda.r9/receipt".to_string(),
            witness: "11".repeat(32),
            node_digest: "22".repeat(32),
            epoch_floor: 1,
        };
        assert_eq!(spec.provisioning_args().unwrap(), None);
        let expected = [
            "dom=glenda.r9",
            "service=rexec",
            "user=ada",
            "uid=9007199254740993",
            "profile=cpu",
            "rpc=/mnt/factotum/rpc",
            "publication=/n/dom/glenda.r9",
            "receipt=/n/dom/glenda.r9/receipt",
            "witness=1111111111111111111111111111111111111111111111111111111111111111",
            "node_digest=2222222222222222222222222222222222222222222222222222222222222222",
            "epoch_floor=1",
        ];
        assert_eq!(spec.program, "/bin/rexexec");
        assert_eq!(spec.args(), expected);
        spec.enabled = true;
        assert_eq!(spec.provisioning_args().unwrap(), Some(expected.iter().map(|s| s.to_string()).collect()));
        assert_eq!(RexecSpec::parse_args(&spec.args()).unwrap(), spec);
        let mut implied = spec.args();
        implied.retain(|arg| !arg.starts_with("service="));
        assert_eq!(RexecSpec::parse_args(&implied).unwrap().service, REXEC_SERVICE);

        for legacy in [
            "addr=0.0.0.0:17009",
            "root=/usr/ada",
            "factotum_rpc=/mnt/factotum/rpc",
            "required_groups=0",
            "crl=/n/dom/glenda.r9/revoked.roar",
            "node=0123456789abcdef",
            "static_key=00",
            "groups_mask=0x1",
        ] {
            let mut bad = spec.args();
            bad.push(legacy.to_string());
            assert!(RexecSpec::parse_args(&bad).is_err(), "{legacy}");
        }
        let positional = RexecSpec::parse_args(&[spec.args(), vec!["/net".to_string()]].concat());
        assert!(positional.is_err());
    }

    #[test]
    fn args_contain_only_canonical_public_fields() {
        let text = canonical_spec().args().join(" ");
        assert!(!text.contains("!priv"));
        assert!(!text.contains("!sign"));
        assert!(!text.contains("!psk"));
        assert!(!text.contains("factotum_rpc="));
        assert!(!text.contains("required_groups="));
        assert!(!text.contains("crl="));
        let (_, rest) = text.split_once(' ').unwrap();
        for field in rest.split(' ') {
            let (name, _) = field.split_once('=').unwrap();
            assert!(
                matches!(
                    name,
                    "addr"
                        | "dom"
                        | "service"
                        | "user"
                        | "uid"
                        | "profile"
                        | "rpc"
                        | "publication"
                        | "receipt"
                        | "witness"
                        | "node_digest"
                        | "epoch_floor"
                        | "root"
                ),
                "unexpected field {name}"
            );
        }
    }
}
