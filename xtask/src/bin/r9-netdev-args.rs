//! Print the shared q35 network builder's arguments as one space-separated line for the
//! gate scripts. Use the embedded q35shell config unless `--config` supplies a file.

use std::process::exit;

use xtask::DEFAULT_NETDEV_CONFIG;
use xtask::config::{Configuration, netdev_args_checked};

/// The pipe-separated mode list is part of the CLI contract.
const USAGE: &str = "usage: r9-netdev-args --mode slirp|tap|vmnet [--pcap <path>] [--config <path>]";

/// Print the usage line plus the specific grievance to stderr and
/// exit 1 — the fail-loud mode-selection discipline (D-01 semantics
/// at the emitter layer; never a silent empty line).
fn usage_exit(detail: &str) -> ! {
    eprintln!("{USAGE}");
    eprintln!("r9-netdev-args: {detail}");
    exit(1);
}

/// Pull a flag's value: either the inline `--flag=value` form or the
/// next argv word; a missing value is a usage error.
fn value_of(flag: &str, inline: Option<String>, rest: &mut impl Iterator<Item = String>) -> String {
    inline.or_else(|| rest.next()).unwrap_or_else(|| usage_exit(&format!("{flag} needs a value")))
}

/// A caller-supplied value is safe to interpolate into the output line
/// only when non-empty and whitespace-free: the committed contract is
/// ONE space-separated line whose tokens contain no spaces, and every
/// consumer word-splits that line back into qemu argv tokens.  A spaced
/// value would silently corrupt the split (the stray fragments become
/// arbitrary qemu options parsed from the path).
fn token_safe(v: &str) -> bool {
    !v.is_empty() && !v.chars().any(char::is_whitespace)
}

fn main() {
    let mut mode: Option<String> = None;
    let mut pcap: Option<String> = None;
    let mut config_path: Option<String> = None;
    let mut rest = std::env::args().skip(1);
    while let Some(arg) = rest.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) => (f.to_string(), Some(v.to_string())),
            None => (arg, None),
        };
        match flag.as_str() {
            "--mode" => mode = Some(value_of(&flag, inline, &mut rest)),
            "--pcap" => pcap = Some(value_of(&flag, inline, &mut rest)),
            "--config" => config_path = Some(value_of(&flag, inline, &mut rest)),
            _ => usage_exit(&format!("unknown argument `{flag}`")),
        }
    }
    let mode = match mode {
        Some(m) => m,
        None => usage_exit("--mode is required"),
    };
    // Reject unknown selectors before generating arguments.
    match mode.as_str() {
        "slirp" | "tap" | "vmnet" => {}
        _ => usage_exit(&format!("unknown mode `{mode}`")),
    }
    // The --pcap path is interpolated verbatim into a filter-dump token,
    // so a spaced/empty value would break the bin's own no-spaces output
    // contract — reject it at the CLI boundary, before any argv exists.
    // (--config is only read from disk, never interpolated into a token,
    // so it needs no such check.)
    if let Some(p) = &pcap {
        if !token_safe(p) {
            usage_exit(&format!(
                "--pcap value {p:?} contains whitespace/is empty — tokens are split on spaces by every consumer"
            ));
        }
    }
    let text = match &config_path {
        Some(p) => std::fs::read_to_string(p)
            .unwrap_or_else(|e| usage_exit(&format!("--config {p}: {e}"))),
        None => DEFAULT_NETDEV_CONFIG.to_string(),
    };
    let config = toml::from_str::<Configuration>(&text)
        .unwrap_or_else(|e| usage_exit(&format!("config parse: {e}")));
    let argv = netdev_args_checked(&config, &mode, pcap.as_deref())
        .unwrap_or_else(|e| usage_exit(&e));
    println!("{}", argv.join(" "));
}

#[cfg(test)]
mod tests {
    use super::token_safe;

    /// The no-spaces token contract the header states and every
    /// consumer's word-split relies on: clean paths pass, empty and
    /// whitespace-carrying values (space, tab, newline) are rejected
    /// at the CLI boundary.
    #[test]
    fn pcap_token_safety_rejects_empty_and_whitespace() {
        assert!(token_safe("/tmp/r9-net-smoke.pcap"));
        assert!(token_safe("out.pcap"));
        assert!(!token_safe(""));
        assert!(!token_safe("/tmp/my dir/x.pcap"));
        assert!(!token_safe("/tmp/x\ty.pcap"));
        assert!(!token_safe("/tmp/x\ny.pcap"));
    }
}
