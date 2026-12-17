//! Drawterm-style command line parsing for the desktop terminal.

use std::fmt;

/// The default CPU server host.
pub const DEFAULT_HOST: &str = "127.0.0.1";
/// The Plan 9 CPU service port.
pub const DEFAULT_PORT: u16 = 17010;
/// The default local window width.
pub const DEFAULT_WIDTH: u32 = 1280;
/// The default local window height.
pub const DEFAULT_HEIGHT: u32 = 800;
/// The default authentication domain.
pub const DEFAULT_DOMAIN: &str = "r9";
/// The default remote command.
pub const DEFAULT_REMOTE_CMD: &str = "rio";

/// The largest accepted window dimension.
pub const MAX_DIMENSION: u32 = 16_384;

/// One parsed run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Options {
    /// The CPU server host.
    pub host: String,
    /// The CPU server port.
    pub port: u16,
    /// The remote Plan 9 user name.
    pub user: String,
    /// The authentication domain.
    pub domain: String,
    /// The pinned domain PSK.
    pub psk: Option<[u8; 32]>,
    /// The pinned CPU server X25519 static public key.
    pub server_pub: Option<[u8; 32]>,
    pub profile: Option<String>,
    pub factotum_rpc: Option<String>,
    /// The initial window width.
    pub width: u32,
    /// The initial window height.
    pub height: u32,
    /// Whether to run the local self-contained demo.
    pub demo: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            host: DEFAULT_HOST.to_string(),
            port: DEFAULT_PORT,
            user: default_user(),
            domain: DEFAULT_DOMAIN.to_string(),
            psk: None,
            server_pub: None,
            profile: None,
            factotum_rpc: None,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            demo: false,
        }
    }
}

impl Options {
    /// The `host:port` connect endpoint.
    pub fn endpoint(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// The remote mode's pinned credentials, if both halves are present.
    pub fn pinned_credentials(&self) -> Option<([u8; 32], [u8; 32])> {
        Some((self.psk?, self.server_pub?))
    }
}

/// What the command line asked for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Invocation {
    /// Run with these options.
    Run(Options),
    /// Print the usage text and exit zero.
    Help,
    /// Print the version and exit zero.
    Version,
}

/// A refused command line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CliError(pub String);

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CliError {}

/// Parse the arguments after the program name.
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Invocation, CliError> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_string(), Some(value.to_string()))
            }
            _ => (arg, None),
        };
        let mut value = |name: &str| -> Result<String, CliError> {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| CliError(format!("{name} needs a value")))
        };
        match flag.as_str() {
            "-h" | "--host" => options.host = value("--host")?,
            "-p" | "--port" => {
                let text = value("--port")?;
                options.port = text
                    .parse::<u16>()
                    .ok()
                    .filter(|port| *port != 0)
                    .ok_or_else(|| CliError(format!("bad port: {text}")))?;
            }
            "-u" | "--user" => options.user = value("--user")?,
            "-d" | "--domain" => options.domain = value("--domain")?,
            "--psk" => options.psk = Some(parse_key("--psk", &value("--psk")?)?),
            "--profile-v2" => {
                let name = value("--profile-v2")?;
                meshsession::segmented::terminal::profile(&name).map_err(CliError)?;
                if options.profile.replace(name).is_some() {
                    return Err(CliError("duplicate v2 profile".into()));
                }
            }
            "--factotum-rpc" => options.factotum_rpc = Some(value("--factotum-rpc")?),
            "--server-pub" => {
                options.server_pub = Some(parse_key("--server-pub", &value("--server-pub")?)?);
            }
            "--width" => options.width = parse_dimension("--width", &value("--width")?)?,
            "--height" => options.height = parse_dimension("--height", &value("--height")?)?,
            "--demo" => options.demo = true,
            "--help" => return Ok(Invocation::Help),
            "--version" | "-V" => return Ok(Invocation::Version),
            other => return Err(CliError(format!("unknown argument: {other}"))),
        }
    }

    if options.profile.is_some()
        && (options.psk.is_some() || options.server_pub.is_some() || options.demo)
    {
        return Err(CliError("--profile-v2 requires a dedicated remote session".into()));
    }
    if let Some(path) = &options.factotum_rpc
        && (options.profile.is_none() || !std::path::Path::new(path).is_absolute())
    {
        return Err(CliError("--factotum-rpc requires --profile-v2 and an absolute path".into()));
    }
    if options.host.is_empty() {
        return Err(CliError("host must not be empty".to_string()));
    }
    if options.user.is_empty() {
        return Err(CliError("user must not be empty".to_string()));
    }
    if options.domain.is_empty() {
        return Err(CliError("domain must not be empty".to_string()));
    }
    Ok(Invocation::Run(options))
}

fn parse_key(name: &str, text: &str) -> Result<[u8; 32], CliError> {
    let text = text.strip_prefix("0x").unwrap_or(text);
    if text.len() != 64 {
        return Err(CliError(format!("{name} must be 64 hex characters")));
    }
    let mut key = [0u8; 32];
    for (index, slot) in key.iter_mut().enumerate() {
        let pair = text.get(index * 2..index * 2 + 2).expect("checked length");
        *slot = u8::from_str_radix(pair, 16)
            .map_err(|_| CliError(format!("{name} is not hexadecimal")))?;
    }
    Ok(key)
}

fn parse_dimension(name: &str, text: &str) -> Result<u32, CliError> {
    let value = text.parse::<u32>().map_err(|_| CliError(format!("bad {name}: {text}")))?;
    if value == 0 || value > MAX_DIMENSION {
        return Err(CliError(format!("{name} must be between 1 and {MAX_DIMENSION}")));
    }
    Ok(value)
}

fn default_user() -> String {
    std::env::var("USER").unwrap_or_else(|_| "glenda".to_string())
}

/// The complete help text.
pub fn usage(program: &str) -> String {
    format!(
        "\
{program} [-h host] [-p port] [-u user] [-d domain]
                [--psk <hex>] [--server-pub <hex>] [--width {DEFAULT_WIDTH}] [--height {DEFAULT_HEIGHT}]
                [--demo]

  -h, --host <host>        CPU server host (default {DEFAULT_HOST})
  -p, --port <port>        CPU server port (default {DEFAULT_PORT})
  -u, --user <user>        remote Plan 9 user (default $USER)
  -d, --domain <domain>    authentication domain (default {DEFAULT_DOMAIN})
      --profile-v2 <name>  certified CPU connection via a protected Factotum profile
      --factotum-rpc <path> mounted local RPC endpoint for --profile-v2
      --psk <hex>          pinned 32-byte domain PSK
      --server-pub <hex>   pinned 32-byte CPU server X25519 key
      --width <pixels>     initial window width (default {DEFAULT_WIDTH})
      --height <pixels>    initial window height (default {DEFAULT_HEIGHT})
      --demo               open a local DevDraw test pattern, no server
      --help               show this help and exit
  -V, --version            show the version and exit

The remote mode uses the pinned Noise_IKpsk2 / 9P2000.aead drawterm path."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn defaults_are_drawterm_shaped() {
        let Invocation::Run(options) = parse(Vec::<String>::new()).unwrap() else {
            panic!("run");
        };
        assert_eq!(options.host, DEFAULT_HOST);
        assert_eq!(options.port, DEFAULT_PORT);
        assert_eq!(options.domain, DEFAULT_DOMAIN);
        assert_eq!((options.width, options.height), (DEFAULT_WIDTH, DEFAULT_HEIGHT));
        assert!(!options.demo);
        assert_eq!(options.endpoint(), "127.0.0.1:17010");
    }

    #[test]
    fn certified_profiles_refuse_downgrade_and_mixed_credentials() {
        let Invocation::Run(options) =
            parse(args(&["--profile-v2=work", "--factotum-rpc", "/mnt/agent/rpc"])).unwrap()
        else {
            panic!("run")
        };
        assert_eq!(options.profile.as_deref(), Some("work"));
        assert!(options.pinned_credentials().is_none());
        for input in [
            vec!["--profile-v2=work", "--demo"],
            vec!["--profile-v2=work", "--profile-v2=x"],
            vec!["--profile-v2=a b"],
            vec!["--factotum-rpc=/tmp/rpc"],
            vec!["--profile-v2=work", "--factotum-rpc=relative"],
        ] {
            assert!(parse(args(&input)).is_err());
        }
        assert!(parse(args(&["--profile-v2=work", "--psk", &"11".repeat(32)])).is_err());
    }

    #[test]
    fn every_flag_parses_in_both_forms() {
        let psk = "11".repeat(32);
        let server = "0x".to_string() + &"22".repeat(32);
        let Invocation::Run(options) = parse(args(&[
            "-h",
            "cpu.lab.r9",
            "-p",
            "5640",
            "-u",
            "glenda",
            "-d",
            "lab.r9",
            "--psk",
            &psk,
            "--server-pub",
            &server,
            "--width",
            "800",
            "--height=600",
            "--demo",
        ]))
        .unwrap() else {
            panic!("run");
        };
        assert_eq!(options.host, "cpu.lab.r9");
        assert_eq!(options.port, 5640);
        assert_eq!(options.user, "glenda");
        assert_eq!(options.domain, "lab.r9");
        assert_eq!(options.psk, Some([0x11; 32]));
        assert_eq!(options.server_pub, Some([0x22; 32]));
        assert_eq!((options.width, options.height), (800, 600));
        assert!(options.demo);
    }

    #[test]
    fn help_and_version_short_circuit() {
        assert_eq!(parse(args(&["--help"])).unwrap(), Invocation::Help);
        assert_eq!(parse(args(&["-V"])).unwrap(), Invocation::Version);
        let usage = usage("r9term-desktop");
        assert!(usage.contains("[-h host]"));
        assert!(usage.contains("--server-pub <hex>"));
        assert!(usage.contains("--demo"));
    }

    #[test]
    fn malformed_values_are_refused() {
        assert!(parse(args(&["--psk", "abcd"])).is_err());
        assert!(parse(args(&["--psk", &"zz".repeat(32)])).is_err());
        assert!(parse(args(&["--server-pub"])).is_err());
        assert!(parse(args(&["-p", "0"])).is_err());
        assert!(parse(args(&["-p", "70000"])).is_err());
        assert!(parse(args(&["--width", "0"])).is_err());
        assert!(parse(args(&["--height", "99999"])).is_err());
        assert!(parse(args(&["--nonsense"])).is_err());
        assert!(parse(args(&["extra"])).is_err());
        assert!(parse(args(&["-h", ""])).is_err());
    }

    #[test]
    fn endpoints_bracket_ipv6() {
        let mut options = Options { host: "fe80::1".to_string(), ..Options::default() };
        assert_eq!(options.endpoint(), "[fe80::1]:17010");
        options.host = "[fe80::1]".to_string();
        assert_eq!(options.endpoint(), "[fe80::1]:17010");
        options.host = "cpu.lab.r9".to_string();
        assert_eq!(options.endpoint(), "cpu.lab.r9:17010");
    }

    #[test]
    fn pinned_credentials_need_both_halves() {
        let mut options = Options::default();
        assert!(options.pinned_credentials().is_none());
        options.psk = Some([1; 32]);
        assert!(options.pinned_credentials().is_none());
        options.server_pub = Some([2; 32]);
        assert_eq!(options.pinned_credentials(), Some(([1; 32], [2; 32])));
    }
}
