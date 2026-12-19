//! Native Plan r9 `starship.toml` prompt engine.
//!
//! The crate is standalone and safe: [`toml_config`] parses the subset of TOML
//! Starship uses (with a generic value tree that preserves unknown keys),
//! [`presets`] supplies built-in configurations, [`style`] compiles Starship
//! style strings to 24-bit SGR, [`format`] expands Starship prompt formats,
//! [`modules`] renders the prompt segments, and [`daemon`] serves a warm 9P
//! namespace at `/srv/starship`.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod daemon;
pub mod format;
pub mod modules;
pub mod presets;
pub mod style;
pub mod toml_config;

pub use daemon::{CliCommand, RcMode, init_rc_script, parse_cli, run_cli as run_cli_with};
pub use toml_config::{
    ConfigEnv, ConfigError, ConfigOrigin, LoadedConfig, StarshipConfig, StdConfigEnv, Value,
    resolve_config,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Parses a config source file and applies its optional `preset` overlay.
pub fn config_from_text(
    source: &str,
    path: Option<&str>,
) -> Result<(StarshipConfig, Option<String>), ConfigError> {
    toml_config::config_from_text(source, path)
}
