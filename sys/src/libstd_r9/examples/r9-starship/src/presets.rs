//! Built-in Starship presets accepted by `r9-starship preset <name>` and used
//! as the built-in fallback configuration when no `starship.toml` exists.

use crate::toml_config::StarshipConfig;

/// Canonical preset names in deterministic order.
pub const PRESET_NAMES: &[&str] = &[
    "nerd-font-symbols",
    "pastel-powerline",
    "tokyo-night",
    "gruvbox-rainbow",
    "plain-text-symbols",
    "pure-preset",
    "plan9-r9",
];

const NERD_FONT_SYMBOLS: &str = r##"
add_newline = true
command_timeout = 500
format = "$username$hostname$directory$git_branch$git_status$rust$nix_shell$r9_mesh$r9_generation$cmd_duration$line_break$character"

[character]
success_symbol = "[❯](bold green) "
error_symbol = "[❯](bold red) "

[directory]
truncation_length = 4
truncation_symbol = "…/"
style = "bold cyan"
read_only = "🔒"
read_only_style = "red"

[git_branch]
symbol = " "
style = "bold purple"

[git_status]
style = "bold red"
untracked = "?"
modified = "!"
staged = "+"
deleted = "✘"
renamed = "»"
conflicted = "🏳"
stashed = "📦"

[username]
style_user = "bold yellow"
style_root = "bold red"

[hostname]
style = "dimmed green"

[cmd_duration]
min_time = 1500
style = "bold yellow"

[rust]
symbol = "🦀 "
style = "bold red"

[nix_shell]
symbol = "❄️ "
style = "bold blue"

[memory_usage]
disabled = true
threshold = 75

[r9_mesh]
symbol = "⌘ "
style = "bold cyan"

[r9_generation]
symbol = "◇ "
style = "bold magenta"
"##;

const PASTEL_POWERLINE: &str = r##"
add_newline = true
command_timeout = 500
palette = "pastel"
format = "$username$hostname$directory$git_branch$git_status$rust$r9_generation$cmd_duration$nix_shell$line_break$character"

[palettes.pastel]
rose = "#f5c2e7"
lavender = "#b4befe"
sky = "#89dceb"
mint = "#a6e3a1"
peach = "#fab387"
yellow = "#f9e2af"
text = "#cdd6f4"
red = "#f38ba8"

[username]
format = "[ $user ]($style)"
style_user = "bg:lavender fg:#1e1e2e"
style_root = "bg:red fg:#1e1e2e"

[hostname]
format = "[ $hostname ]($style)"
style = "bg:rose fg:#1e1e2e"

[directory]
format = "[ $path ]($style)"
style = "bg:sky fg:#1e1e2e"
truncation_length = 4
truncation_symbol = "…/"

[git_branch]
format = "[ $symbol$branch ]($style)"
symbol = " "
style = "bg:mint fg:#1e1e2e"

[git_status]
format = "[ $all_status$ahead_behind ]($style)"
style = "bg:peach fg:#1e1e2e"

[rust]
format = "[ $symbol$version ]($style)"
symbol = "🦀 "
style = "bg:lavender fg:#1e1e2e"

[r9_generation]
format = "[ $symbol$generation ]($style)"
symbol = "◇ "
style = "bg:yellow fg:#1e1e2e"

[cmd_duration]
format = "[ $duration ]($style)"
style = "bg:peach fg:#1e1e2e"

[nix_shell]
format = "[ $symbol$state ]($style)"
symbol = "❄️ "
style = "bg:sky fg:#1e1e2e"

[character]
success_symbol = "[❯](bold fg:rose) "
error_symbol = "[❯](bold fg:red) "
"##;

const TOKYO_NIGHT: &str = r##"
add_newline = true
command_timeout = 500
palette = "tokyo-night"
format = "$username$hostname$directory$git_branch$git_status$rust$nix_shell$r9_mesh$r9_generation$cmd_duration$line_break$character"

[palettes.tokyo-night]
blue = "#7aa2f7"
purple = "#bb9af7"
cyan = "#7dcfff"
green = "#9ece6a"
red = "#f7768e"
yellow = "#e0af68"
orange = "#ff9e64"
comment = "#565f89"
fg = "#c0caf5"
bg = "#1a1b26"

[username]
format = "[ $user ]($style)"
style_user = "bold fg:blue"
style_root = "bold fg:red"

[hostname]
format = "[ $hostname ]($style)"
style = "dimmed fg:comment"

[directory]
format = "[ $path ]($style)"
style = "bold fg:blue"
truncation_length = 4
truncation_symbol = "…/"

[git_branch]
format = "[ $symbol$branch ]($style)"
symbol = " "
style = "bold fg:purple"

[git_status]
format = "([ $all_status$ahead_behind ]($style) )"
style = "bold fg:red"
untracked = "?"
modified = "!"
staged = "+"
deleted = "✘"
renamed = "»"
conflicted = "🏳"
stashed = "📦"

[rust]
format = "[ $symbol$version ]($style)"
symbol = "🦀 "
style = "bold fg:orange"

[nix_shell]
format = "[ $symbol$state ]($style)"
symbol = "❄️ "
style = "bold fg:cyan"

[r9_mesh]
format = "[ $symbol$domain ]($style)"
symbol = "⌘ "
style = "bold fg:green"

[r9_generation]
format = "[ $symbol$generation ]($style)"
symbol = "◇ "
style = "bold fg:purple"

[cmd_duration]
format = "[ $duration ]($style)"
min_time = 1500
style = "bold fg:yellow"

[character]
success_symbol = "[❯](bold fg:green) "
error_symbol = "[❯](bold fg:red) "
"##;

const GRUVBOX_RAINBOW: &str = r##"
add_newline = true
command_timeout = 500
palette = "gruvbox"
format = "$directory$git_branch$git_status$rust$r9_generation$line_break$character"

[palettes.gruvbox]
orange = "#fe8019"
yellow = "#fabd2f"
green = "#b8bb26"
aqua = "#8ec07c"
blue = "#83a598"
purple = "#d3869b"
red = "#fb4934"
fg = "#ebdbb2"
bg = "#282828"

[directory]
format = "[ $path ]($style)"
style = "bold fg:orange"
truncation_length = 3
truncation_symbol = "…/"

[git_branch]
format = "[ $symbol$branch ]($style)"
symbol = " "
style = "bold fg:green"

[git_status]
format = "([ $all_status$ahead_behind ]($style) )"
style = "bold fg:red"

[rust]
format = "[ $symbol$version ]($style)"
symbol = "🦀 "
style = "bold fg:aqua"

[r9_generation]
format = "[ $symbol$generation ]($style)"
symbol = "◇ "
style = "bold fg:purple"

[character]
success_symbol = "[❯](bold fg:yellow) "
error_symbol = "[❯](bold fg:red) "
"##;

const PLAIN_TEXT_SYMBOLS: &str = r##"
add_newline = true
command_timeout = 500
format = "$username$hostname$directory$git_branch$git_status$rust$nix_shell$r9_mesh$r9_generation$cmd_duration$line_break$character"

[character]
success_symbol = "[>](bold green) "
error_symbol = "[>](bold red) "

[directory]
truncation_length = 0
truncation_symbol = ".../"
style = "bold cyan"
read_only = " [RO]"
read_only_style = "red"

[git_branch]
symbol = "git:"
style = "bold purple"

[git_status]
style = "bold red"
untracked = "?"
modified = "!"
staged = "+"
deleted = "x"
renamed = ">"
conflicted = "!"
stashed = "%"

[username]
style_user = "bold yellow"
style_root = "bold red"

[hostname]
style = "dimmed green"

[cmd_duration]
min_time = 1500
format = "took [$duration]($style) "
style = "bold yellow"

[rust]
symbol = "rust:"
style = "bold red"

[nix_shell]
symbol = "nix:"
style = "bold blue"

[memory_usage]
disabled = true
threshold = 75

[r9_mesh]
symbol = "mesh:"
style = "bold cyan"

[r9_generation]
symbol = "gen:"
style = "bold magenta"
"##;

const PURE_PRESET: &str = r##"
add_newline = false
command_timeout = 500
palette = "pure"
format = "$username$hostname$directory$git_branch$git_status$rust$r9_generation$line_break$character"

[palettes.pure]
purple = "#9d7cd8"
cyan = "#5fd4e5"
yellow = "#ffd866"
red = "#ff6b6b"
green = "#a9dc76"
gray = "#7f8c9a"

[username]
format = "[ $user ]($style)"
style_user = "bold fg:cyan"
style_root = "bold fg:red"

[hostname]
format = "[ $hostname ]($style)"
style = "dimmed fg:gray"

[directory]
format = "[ $path ]($style)"
style = "bold fg:cyan"
truncation_length = 3
truncation_symbol = "…/"

[git_branch]
format = "[ $symbol$branch ]($style)"
symbol = "git:"
style = "bold fg:purple"

[git_status]
format = "([ $all_status$ahead_behind ]($style) )"
style = "bold fg:red"

[rust]
format = "[ $symbol$version ]($style)"
symbol = "rust:"
style = "bold fg:yellow"

[r9_generation]
format = "[ $symbol$generation ]($style)"
symbol = "gen:"
style = "bold fg:green"

[character]
success_symbol = "[❯](bold fg:purple) "
error_symbol = "[❯](bold fg:red) "
"##;

const PLAN9_R9: &str = r##"
add_newline = true
command_timeout = 500
palette = "plan9"
format = "$username$hostname$directory$git_branch$git_status$rust$r9_mesh$r9_generation$cmd_duration$line_break$character"

[palettes.plan9]
yellow = "#ffd800"
cyan = "#00e5ff"
blue = "#5f87ff"
magenta = "#ff5fd2"
green = "#00ff00"
red = "#ff5f5f"
gray = "#cccccc"

[username]
style_user = "bold fg:yellow"
style_root = "bold fg:red"

[hostname]
style = "fg:gray"

[directory]
style = "bold fg:cyan"
truncation_length = 4
truncation_symbol = "…/"
read_only = " [RO]"
read_only_style = "fg:red"

[git_branch]
symbol = "git:"
style = "bold fg:magenta"

[git_status]
style = "bold fg:red"
untracked = "?"
modified = "!"
staged = "+"
deleted = "x"
renamed = ">"
conflicted = "!"
stashed = "%"

[rust]
symbol = "rust:"
style = "bold fg:blue"

[r9_mesh]
symbol = "mesh:"
style = "bold fg:green"

[r9_generation]
symbol = "gen:"
style = "bold fg:gray"

[cmd_duration]
min_time = 1000
style = "fg:yellow"

[character]
success_symbol = "[%](bold fg:yellow) "
error_symbol = "[%](bold fg:red) "
"##;

/// The TOML source for a built-in preset, or `None` for an unknown name.
pub fn preset_source(name: &str) -> Option<&'static str> {
    match name {
        "nerd-font-symbols" => Some(NERD_FONT_SYMBOLS),
        "pastel-powerline" => Some(PASTEL_POWERLINE),
        "tokyo-night" => Some(TOKYO_NIGHT),
        "gruvbox-rainbow" => Some(GRUVBOX_RAINBOW),
        "plain-text-symbols" => Some(PLAIN_TEXT_SYMBOLS),
        "pure-preset" => Some(PURE_PRESET),
        "plan9-r9" => Some(PLAN9_R9),
        _ => None,
    }
}

/// Parses a built-in preset into a configuration.
pub fn preset_config(name: &str) -> Option<StarshipConfig> {
    let source = preset_source(name)?;
    StarshipConfig::from_toml(source).ok()
}

/// Selects the built-in default preset for a `COLORTERM` value.
pub fn default_preset_for_colorterm(colorterm: Option<&str>) -> &'static str {
    match colorterm {
        Some(value) if value.eq_ignore_ascii_case("truecolor") => "nerd-font-symbols",
        _ => "plain-text-symbols",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_named_preset_parses_and_round_trips() {
        for name in PRESET_NAMES {
            let config = preset_config(name).unwrap_or_else(|| panic!("preset `{name}` must parse"));
            assert!(config.format().is_some(), "preset `{name}` needs a format");
            assert!(config.add_newline() || name == &"pure-preset");
            assert!(config.command_timeout() > 0);
            if let Some(palette) = config.palette() {
                let colors = config
                    .palette_colors(palette)
                    .unwrap_or_else(|| panic!("preset `{name}` palette `{palette}` must exist"));
                assert!(!colors.is_empty(), "preset `{name}` palette must have colors");
                for (key, value) in colors {
                    let text = value.as_str().unwrap_or_else(|| panic!("{name}: {key} must be a string"));
                    assert!(text.starts_with('#') && text.len() == 7, "{name}: {key} = {text}");
                }
            }
            let reparsed = StarshipConfig::from_toml(&config.to_toml_string()).unwrap();
            assert_eq!(config, reparsed, "preset `{name}` must round-trip");
        }
    }

    #[test]
    fn plain_text_symbols_uses_ascii_symbols_only() {
        let config = preset_config("plain-text-symbols").unwrap();
        for table in ["character", "directory", "git_branch", "git_status", "rust", "nix_shell", "r9_mesh", "r9_generation"] {
            let entries = config.table(table).unwrap_or_else(|| panic!("missing [{table}]"));
            for (key, value) in entries {
                if let Some(text) = value.as_str() {
                    assert!(text.is_ascii(), "plain-text-symbols {table}.{key} is not ASCII: {text:?}");
                }
            }
        }
    }

    #[test]
    fn every_plan_module_has_a_section_in_the_nerd_preset() {
        let config = preset_config("nerd-font-symbols").unwrap();
        for module in [
            "character", "directory", "git_branch", "git_status", "username", "hostname",
            "cmd_duration", "rust", "nix_shell", "memory_usage", "r9_mesh", "r9_generation",
        ] {
            assert!(config.table(module).is_some(), "missing preset section [{module}]");
        }
    }

    #[test]
    fn default_preset_follows_colorterm() {
        assert_eq!(default_preset_for_colorterm(Some("truecolor")), "nerd-font-symbols");
        assert_eq!(default_preset_for_colorterm(Some("TRUECOLOR")), "nerd-font-symbols");
        assert_eq!(default_preset_for_colorterm(Some("")), "plain-text-symbols");
        assert_eq!(default_preset_for_colorterm(None), "plain-text-symbols");
        assert!(preset_config("not-a-preset").is_none());
    }

    #[test]
    fn preset_names_have_the_exact_contract_spelling() {
        assert!(PRESET_NAMES.contains(&"gruvbox-rainbow"));
        assert!(PRESET_NAMES.contains(&"plan9-r9"));
        assert_eq_len(PRESET_NAMES, 7);
    }

    fn assert_eq_len<T>(slice: &[T], expected: usize) {
        assert_eq!(slice.len(), expected);
    }
}
