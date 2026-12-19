//! Language and environment modules: `rust`, `nix_shell`, `memory_usage`.

use crate::format::{MapContext, expand_with};
use crate::modules::{
    MemoryStats, ModuleTable, PromptContext, PromptEnv, parse_swap_stats,
};
use crate::style::Palette;
use crate::toml_config::{StarshipConfig, Value};

pub fn render_rust(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["rust"]);
    if table.disabled() {
        return String::new();
    }
    let cwd = context.cwd.clone().unwrap_or_else(|| env.cwd());
    let extensions = table.get_strings(&["detect_extensions", "detectExtensions"], &["rs"]);
    let files = table.get_strings(&["detect_files", "detectFiles"], &["Cargo.toml"]);
    let entries = env.list_dir(&cwd);
    let detected = entries.iter().any(|entry| {
        files.iter().any(|file| file == entry)
            || extensions.iter().any(|extension| {
                entry.strip_suffix(extension.as_str())
                    .and_then(|prefix| prefix.strip_suffix('.'))
                    .is_some_and(|stem| !stem.is_empty())
            })
    });
    if !detected {
        return String::new();
    }
    let version = env
        .read_file(&format!("{cwd}/Cargo.toml"))
        .and_then(|text| StarshipConfig::from_toml(&text).ok())
        .and_then(|cargo| cargo.get_path(&["package", "version"]).and_then(Value::as_str).map(str::to_owned));
    let symbol = table.get_str(&["symbol"], "🦀 ");
    let style = table.get_str(&["style"], "bold red");
    let format = table.get_str(&["format"], "[$symbol$version]($style) ");
    let mut vars = MapContext::new();
    vars.set_template("symbol", symbol);
    vars.set_literal("version", version.unwrap_or_default());
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

pub fn render_nix_shell(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    _context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["nix_shell", "nixShell"]);
    if table.disabled() {
        return String::new();
    }
    let Some(value) = env.env("IN_NIX_SHELL").filter(|value| !value.trim().is_empty()) else {
        return String::new();
    };
    let pure_msg = table.get_str(&["pure_msg", "pureMsg"], "pure");
    let impure_msg = table.get_str(&["impure_msg", "impureMsg"], "impure");
    let state = match value.trim() {
        "pure" => pure_msg,
        _ => impure_msg,
    };
    let symbol = table.get_str(&["symbol"], "❄️ ");
    let style = table.get_str(&["style"], "bold blue");
    let format = table.get_str(&["format"], "[$symbol$state]($style) ");
    let mut vars = MapContext::new();
    vars.set_template("symbol", symbol);
    vars.set_literal("state", state);
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

pub fn render_memory_usage(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    _context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["memory_usage", "memoryUsage"]);
    if table.disabled() {
        return String::new();
    }
    let Some(stats) = env.memory_stats() else { return String::new() };
    let threshold = table.get_u64(&["threshold"], 75);
    let ram_percent = stats.ram_percent();
    let swap_percent = stats.swap_percent();
    let percentage = if stats.ram_total > 0 { ram_percent } else { swap_percent };
    if u64::from(percentage) < threshold {
        return String::new();
    }
    let symbol = table.get_str(&["symbol"], "mem ");
    let style = table.get_str(&["style"], "bold yellow");
    let format = table.get_str(&["format"], "[$symbol$ram]($style) ");
    let mut vars = MapContext::new();
    vars.set_template("symbol", symbol);
    vars.set_literal("ram", format!("{ram_percent}%"));
    vars.set_literal("swap", format!("{swap_percent}%"));
    vars.set_literal("percentage", format!("{percentage}%"));
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

/// Parses `#c/swap` for the real environment; exposed for tests.
pub fn swap_stats(text: &str) -> Option<MemoryStats> {
    parse_swap_stats(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::test_support::MockEnv;

    #[test]
    fn rust_detects_cargo_toml_and_version() {
        let mut env = MockEnv::new("/work/proj");
        env.set_listing("/work/proj", &["Cargo.toml", "src"]);
        env.set_file("/work/proj/Cargo.toml", "[package]\nname = \"demo\"\nversion = \"1.2.3\"\n");
        let config = StarshipConfig::from_toml(
            "[rust]\nsymbol = \"rs \"\nformat = \"[$symbol$version]($style)\"\nstyle = \"bold fg:#ff0000\"\n",
        )
        .unwrap();
        let out = render_rust(&config, &env, &PromptContext::default(), &Palette::default());
        assert_eq!(out, "\x1b[1;38;2;255;0;0mrs 1.2.3\x1b[0m");
    }

    #[test]
    fn rust_detects_rs_extension_and_respects_disabled() {
        let mut env = MockEnv::new("/work/plain");
        env.set_listing("/work/plain", &["main.rs"]);
        let config = StarshipConfig::from_toml(
            "[rust]\nformat = \"$symbol\"\nsymbol = \"rust\"\ndetect_extensions = [\"rs\"]\ndetect_files = []\n",
        )
        .unwrap();
        assert_eq!(render_rust(&config, &env, &PromptContext::default(), &Palette::default()), "rust");
        env.set_listing("/work/plain", &["README"]);
        assert!(render_rust(&config, &env, &PromptContext::default(), &Palette::default()).is_empty());
        let disabled = StarshipConfig::from_toml("[rust]\ndisabled = true\n").unwrap();
        env.set_listing("/work/plain", &["Cargo.toml"]);
        assert!(render_rust(&disabled, &env, &PromptContext::default(), &Palette::default()).is_empty());
    }

    #[test]
    fn nix_shell_handles_pure_impure_unset_and_disabled() {
        let palette = Palette::default();
        let mut env = MockEnv::new("/");
        env.set_env("IN_NIX_SHELL", "pure");
        let config = StarshipConfig::from_toml(
            "[nix_shell]\nsymbol = \"nix \"\nformat = \"$symbol$state\"\npure_msg = \"pure\"\nimpure_msg = \"impure\"\n",
        )
        .unwrap();
        assert_eq!(render_nix_shell(&config, &env, &PromptContext::default(), &palette), "nix pure");
        env.set_env("IN_NIX_SHELL", "impure");
        assert_eq!(render_nix_shell(&config, &env, &PromptContext::default(), &palette), "nix impure");
        let disabled = StarshipConfig::from_toml("[nix_shell]\ndisabled = true\n").unwrap();
        assert!(render_nix_shell(&disabled, &env, &PromptContext::default(), &palette).is_empty());
        let env = MockEnv::new("/");
        assert!(render_nix_shell(&config, &env, &PromptContext::default(), &palette).is_empty());
    }

    #[test]
    fn memory_usage_parses_swap_and_applies_threshold() {
        let stats = swap_stats("100/1000 user\n10/100 swap\nzram: bytes=0 arenas=0\n").unwrap();
        assert_eq!(stats.ram_percent(), 10);
        assert_eq!(stats.swap_percent(), 10);
        let mut env = MockEnv::new("/");
        env.memory = Some(MemoryStats { ram_used: 3, ram_total: 4, swap_used: 1, swap_total: 4 });
        let palette = Palette::default();
        let config = StarshipConfig::from_toml(
            "[memory_usage]\nthreshold = 50\nsymbol = \"mem \"\nformat = \"$symbol$ram/$swap\"\n",
        )
        .unwrap();
        assert_eq!(render_memory_usage(&config, &env, &PromptContext::default(), &palette), "mem 75%/25%");
        let high = StarshipConfig::from_toml("[memory_usage]\nthreshold = 90\n").unwrap();
        assert!(render_memory_usage(&high, &env, &PromptContext::default(), &palette).is_empty());
        let disabled = StarshipConfig::from_toml("[memory_usage]\ndisabled = true\n").unwrap();
        assert!(render_memory_usage(&disabled, &env, &PromptContext::default(), &palette).is_empty());
    }
}
