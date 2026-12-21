//! Shared build, image and gate support. Both the q35 boot steps and `r9-netdev-args` use
//! `config::netdev_args_checked` to turn a network mode into QEMU arguments.

pub mod config;
pub mod bootstrap;
pub mod flash;
pub mod image;
pub mod lintcontract;
pub mod miri;
pub mod mkpaqfs;
pub mod multicall;
pub mod overlay_lints;
pub mod pkgstore;
pub mod rforkh;
pub mod std_build;
pub mod std_overlay;
pub mod std_upstream;
pub mod symbolize;
pub mod test9p;
pub mod testuser;
pub mod uregcheck;

use std::{env, fmt};

use clap::ArgMatches;

pub type DynError = Box<dyn std::error::Error>;
pub type Result<T> = std::result::Result<T, DynError>;

/// The cargo profile the build steps target (debug is the gate
/// default; --release flips it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Profile {
    Debug,
    Release,
}

impl Profile {
    pub fn from(matches: &ArgMatches) -> Self {
        if matches.get_flag("release") { Profile::Release } else { Profile::Debug }
    }

    pub fn dir(&self) -> &'static str {
        match self {
            Profile::Debug => "debug",
            Profile::Release => "release",
        }
    }
}

impl fmt::Display for Profile {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

/// The arch selector every step takes on the command line.
#[derive(Clone, Copy, Debug, PartialEq, clap::ValueEnum)]
pub enum Arch {
    Aarch64,
    Riscv64,
    X86_64,
}

impl Arch {
    pub fn from(matches: &ArgMatches) -> Self {
        *matches.get_one::<Arch>("arch").unwrap_or(&Arch::X86_64)
    }

    pub fn qemu_system(&self) -> String {
        env_or(
            "QEMU",
            match self {
                Arch::Aarch64 => "qemu-system-aarch64",
                Arch::Riscv64 => "qemu-system-riscv64",
                Arch::X86_64 => "qemu-system-x86_64",
            },
        )
    }

    pub fn target(&self) -> String {
        env_or("TARGET", format!("{}-unknown-none-elf", self.to_string().to_lowercase()).as_str())
    }
}

impl fmt::Display for Arch {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

/// Env lookup with a default (the old bin-root helper, shared by both
/// bins through the lib).
pub fn env_or(var: &str, default: &str) -> String {
    let default = default.to_string();
    env::var(var).unwrap_or(default)
}

// The ONE netdev argv builder and its testable core, re-exported at
// the lib root so both front-ends name them exactly as the D-05
// contract does.  (Defined in config beside the Netdev tables they
// read; this re-export is the public seam.)
pub use config::{netdev_args, netdev_args_checked};

/// Embed the q35shell network tables so the standalone emitter needs no checkout.
pub const DEFAULT_NETDEV_CONFIG: &str = include_str!("../../x86_64/lib/config_q35shell.toml");

#[cfg(test)]
mod tests {
    use super::DEFAULT_NETDEV_CONFIG;
    use crate::config::Configuration;

    /// The embedded configuration defaults to slirp.
    #[test]
    fn netdev_embedded_default_config_is_slirp() {
        let config: Configuration =
            toml::from_str(DEFAULT_NETDEV_CONFIG).expect("embedded q35shell TOML must parse");
        let netdev = config
            .qemu
            .as_ref()
            .and_then(|q| q.netdev.as_ref())
            .expect("embedded q35shell TOML carries a netdev table");
        assert_eq!(netdev.default, "slirp");
    }

    /// Check the three modes and default selector for the listed q35 profiles.
    #[test]
    fn netdev_all_q35_tomls_carry_the_mode_tables() {
        let configs = [
            ("config_q35", include_str!("../../x86_64/lib/config_q35.toml")),
            ("config_q35auth", include_str!("../../x86_64/lib/config_q35auth.toml")),
            ("config_q35churnshell", include_str!("../../x86_64/lib/config_q35churnshell.toml")),
            ("config_q35cpu", include_str!("../../x86_64/lib/config_q35cpu.toml")),
            ("config_q35exec", include_str!("../../x86_64/lib/config_q35exec.toml")),
            ("config_q35lowmcfg", include_str!("../../x86_64/lib/config_q35lowmcfg.toml")),
            ("config_q35net", include_str!("../../x86_64/lib/config_q35net.toml")),
            ("config_q35shell", include_str!("../../x86_64/lib/config_q35shell.toml")),
        ];
        for (name, text) in configs {
            let config: Configuration = toml::from_str(text)
                .unwrap_or_else(|e| panic!("{name}: committed TOML must parse: {e}"));
            let netdev = config
                .qemu
                .as_ref()
                .and_then(|q| q.netdev.as_ref())
                .unwrap_or_else(|| panic!("{name}: committed TOML carries a netdev table"));
            assert_eq!(netdev.default, "slirp", "{name}: default selector");
            assert!(netdev.slirp.is_some(), "{name}: slirp sub-table");
            assert!(netdev.tap.is_some(), "{name}: tap sub-table");
            assert!(netdev.vmnet.is_some(), "{name}: vmnet sub-table");
        }
    }
}
