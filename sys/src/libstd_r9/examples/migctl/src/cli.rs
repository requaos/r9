//! Argument parsing for the operator CLI.
//!
//! ```text
//! migctl migrate <pid> <target_node>
//! migctl move <pid> --to <node_hex|auto>
//! migctl drain [--target <node_hex|auto>] [--dry-run]
//! migctl status [<sid>]
//! migctl ls-targets
//!
//! common: [--discovery <dir>] [--status-dir <dir>] [--revoked <path>]
//!         [--keys <path>] [--mig-root <dir>] [--proc-root <dir>] [--dom <name>]
//!         [--arch <arch>] [--group <decimal GID>]... [--min-ram-mb <n>]
//! ```

use crypto::identity::Gid;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Migrate { pid: u32, target: String },
    Move { pid: u32, target: String },
    Drain { target: Option<String>, dry_run: bool },
    Status { sid: Option<String> },
    LsTargets,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Options {
    pub discovery: Option<String>,
    pub status_dir: Option<String>,
    pub revoked: Option<String>,
    pub keys: Option<String>,
    pub mig_root: String,
    pub proc_root: String,
    pub dom: String,
    pub arch: String,
    pub groups: Vec<u64>,
    pub min_ram_mb: u64,
    pub target: Option<String>,
    pub dry_run: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            discovery: None,
            status_dir: None,
            revoked: None,
            keys: None,
            mig_root: "/mnt/mig".to_string(),
            proc_root: "/proc".to_string(),
            dom: "r9".to_string(),
            arch: std::env::consts::ARCH.to_string(),
            groups: Vec::new(),
            min_ram_mb: 0,
            target: None,
            dry_run: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cli {
    pub command: Command,
    pub options: Options,
}

pub fn parse(args: &[String]) -> Result<Cli, String> {
    let mut options = Options::default();
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let mut take = |name: &str| -> Result<String, String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| format!("{name} needs a value"))
        };
        match arg {
            "--discovery" => options.discovery = Some(take("--discovery")?),
            "--status-dir" => options.status_dir = Some(take("--status-dir")?),
            "--revoked" => options.revoked = Some(take("--revoked")?),
            "--keys" => options.keys = Some(take("--keys")?),
            "--mig-root" => options.mig_root = take("--mig-root")?,
            "--proc-root" => options.proc_root = take("--proc-root")?,
            "--dom" => options.dom = take("--dom")?,
            "--arch" => options.arch = take("--arch")?,
            "--group" => {
                let raw = take("--group")?;
                let gid: Gid = raw
                    .parse()
                    .map_err(|_| format!("bad group GID {raw}: expected decimal u64"))?;
                options.groups.push(gid.0);
            }
            "--groups" => {
                return Err(
                    "--groups mask is removed; use repeatable --group <decimal GID>".to_string()
                );
            }
            "--min-ram-mb" => options.min_ram_mb = parse_number(&take("--min-ram-mb")?)?,
            "--to" | "--target" => options.target = Some(take(arg)?),
            "--dry-run" => options.dry_run = true,
            _ if arg.starts_with("--") => return Err(format!("unknown option {arg}")),
            _ => positional.push(arg.to_string()),
        }
        i += 1;
    }
    let command = match positional.first().map(String::as_str) {
        Some("migrate") => {
            let pid =
                positional.get(1).ok_or("migrate needs <pid>")?.parse().map_err(|_| "bad pid")?;
            let target = positional.get(2).ok_or("migrate needs <target_node>")?.clone();
            Command::Migrate { pid, target }
        }
        Some("move") => {
            let pid =
                positional.get(1).ok_or("move needs <pid>")?.parse().map_err(|_| "bad pid")?;
            let target = options.target.clone().ok_or("move needs --to <node_hex|auto>")?;
            Command::Move { pid, target }
        }
        Some("drain") => {
            Command::Drain { target: options.target.clone(), dry_run: options.dry_run }
        }
        Some("status") => Command::Status { sid: positional.get(1).cloned() },
        Some("ls-targets") => Command::LsTargets,
        Some(other) => return Err(format!("unknown command {other}")),
        None => return Err("missing command".to_string()),
    };
    Ok(Cli { command, options })
}

fn parse_number(text: &str) -> Result<u64, String> {
    match text.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| format!("bad number {text}")),
        None => text.parse().map_err(|_| format!("bad number {text}")),
    }
}

pub fn usage() -> &'static str {
    "usage:
  migctl migrate <pid> <target_node>
  migctl move <pid> --to <node_hex|auto>
  migctl drain [--target <node_hex|auto>] [--dry-run]
  migctl status [<sid>]
  migctl ls-targets

common: [--discovery <dir>] [--status-dir <dir>] [--revoked <path>]
        [--keys <path>] [--mig-root <dir>] [--proc-root <dir>] [--dom <name>]
        [--arch <arch>] [--group <decimal GID>]... [--min-ram-mb <n>]"
}
