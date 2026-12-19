//! Starship style grammar → ANSI SGR.
//!
//! Styles support the six attributes (`bold`, `italic`, `underline`,
//! `dimmed`, `inverted`, `strikethrough`), `fg:`/`bg:` colors (24-bit hex,
//! palette names, named ANSI colors, and 256-color indices), `none`, and
//! graceful ignoring of unknown tokens.

use std::collections::BTreeMap;

use crate::toml_config::StarshipConfig;

/// A named 16-color ANSI color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamedColor {
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Purple,
    Cyan,
    White,
    BrightBlack,
    BrightRed,
    BrightGreen,
    BrightYellow,
    BrightBlue,
    BrightPurple,
    BrightCyan,
    BrightWhite,
}

impl NamedColor {
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "black" => Some(Self::Black),
            "red" => Some(Self::Red),
            "green" => Some(Self::Green),
            "yellow" => Some(Self::Yellow),
            "blue" => Some(Self::Blue),
            "purple" | "magenta" => Some(Self::Purple),
            "cyan" => Some(Self::Cyan),
            "white" => Some(Self::White),
            "bright-black" | "bright_black" | "brightblack" => Some(Self::BrightBlack),
            "bright-red" | "bright_red" | "brightred" => Some(Self::BrightRed),
            "bright-green" | "bright_green" | "brightgreen" => Some(Self::BrightGreen),
            "bright-yellow" | "bright_yellow" | "brightyellow" => Some(Self::BrightYellow),
            "bright-blue" | "bright_blue" | "brightblue" => Some(Self::BrightBlue),
            "bright-purple" | "bright_magenta" | "bright-magenta" | "brightmagenta" => {
                Some(Self::BrightPurple)
            }
            "bright-cyan" | "bright_cyan" | "brightcyan" => Some(Self::BrightCyan),
            "bright-white" | "bright_white" | "brightwhite" => Some(Self::BrightWhite),
            _ => None,
        }
    }

    pub fn fg_code(self) -> &'static str {
        match self {
            Self::Black => "30",
            Self::Red => "31",
            Self::Green => "32",
            Self::Yellow => "33",
            Self::Blue => "34",
            Self::Purple => "35",
            Self::Cyan => "36",
            Self::White => "37",
            Self::BrightBlack => "90",
            Self::BrightRed => "91",
            Self::BrightGreen => "92",
            Self::BrightYellow => "93",
            Self::BrightBlue => "94",
            Self::BrightPurple => "95",
            Self::BrightCyan => "96",
            Self::BrightWhite => "97",
        }
    }

    pub fn bg_code(self) -> &'static str {
        match self {
            Self::Black => "40",
            Self::Red => "41",
            Self::Green => "42",
            Self::Yellow => "43",
            Self::Blue => "44",
            Self::Purple => "45",
            Self::Cyan => "46",
            Self::White => "47",
            Self::BrightBlack => "100",
            Self::BrightRed => "101",
            Self::BrightGreen => "102",
            Self::BrightYellow => "103",
            Self::BrightBlue => "104",
            Self::BrightPurple => "105",
            Self::BrightCyan => "106",
            Self::BrightWhite => "107",
        }
    }
}

/// A compiled color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Named(NamedColor),
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl Color {
    /// Parses `#RRGGBB` (or `#RGB`).
    pub fn parse_hex(text: &str) -> Option<Self> {
        let hex = text.strip_prefix('#')?;
        let (red, green, blue) = match hex.len() {
            6 => {
                let red = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let green = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let blue = u8::from_str_radix(&hex[4..6], 16).ok()?;
                (red, green, blue)
            }
            3 => {
                let red = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let green = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let blue = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                (red, green, blue)
            }
            _ => return None,
        };
        Some(Color::Rgb(red, green, blue))
    }

    /// Parses a foreground/background color token: hex, palette key, named
    /// ANSI color, or an 8-bit index.
    pub fn parse(spec: &str, palette: &Palette) -> Option<Self> {
        if spec.is_empty() {
            return None;
        }
        if spec.starts_with('#') {
            return Self::parse_hex(spec);
        }
        if let Some(value) = palette.resolve(spec) {
            return Some(value);
        }
        if let Some(named) = NamedColor::parse(spec) {
            return Some(Color::Named(named));
        }
        if let Ok(index) = spec.parse::<u8>() {
            return Some(Color::Indexed(index));
        }
        None
    }

    fn fg_param(self) -> String {
        match self {
            Color::Named(named) => named.fg_code().to_owned(),
            Color::Indexed(index) => format!("38;5;{index}"),
            Color::Rgb(red, green, blue) => format!("38;2;{red};{green};{blue}"),
        }
    }

    fn bg_param(self) -> String {
        match self {
            Color::Named(named) => named.bg_code().to_owned(),
            Color::Indexed(index) => format!("48;5;{index}"),
            Color::Rgb(red, green, blue) => format!("48;2;{red};{green};{blue}"),
        }
    }
}

/// The active named palette of a config.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Palette {
    name: Option<String>,
    colors: BTreeMap<String, String>,
}

impl Palette {
    pub fn new(name: Option<String>, colors: BTreeMap<String, String>) -> Self {
        Self { name, colors }
    }

    pub fn from_config(config: &StarshipConfig) -> Self {
        let name = config.palette().map(str::to_owned);
        let colors = name
            .as_deref()
            .and_then(|palette_name| config.palette_colors(palette_name))
            .map(|table| {
                table
                    .iter()
                    .filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_owned())))
                    .collect()
            })
            .unwrap_or_default();
        Self { name, colors }
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn entries(&self) -> &BTreeMap<String, String> {
        &self.colors
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.colors.get(key).map(String::as_str)
    }

    pub fn resolve(&self, key: &str) -> Option<Color> {
        self.resolve_depth(key, 0)
    }

    fn resolve_depth(&self, key: &str, depth: usize) -> Option<Color> {
        if depth > 8 {
            return None;
        }
        let value = self.colors.get(key)?;
        if value.starts_with('#') {
            return Color::parse_hex(value);
        }
        if let Some(nested) = self.resolve_depth(value, depth + 1) {
            return Some(nested);
        }
        if let Some(named) = NamedColor::parse(value) {
            return Some(Color::Named(named));
        }
        value.parse::<u8>().ok().map(Color::Indexed)
    }
}

/// A compiled Starship style.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub dimmed: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverted: bool,
    pub strikethrough: bool,
    pub fg: Option<Color>,
    pub bg: Option<Color>,
}

impl Style {
    pub fn parse(input: &str, palette: &Palette) -> Self {
        let mut style = Style::default();
        for token in input.split_whitespace() {
            match token {
                "bold" => style.bold = true,
                "dimmed" | "dim" => style.dimmed = true,
                "italic" => style.italic = true,
                "underline" => style.underline = true,
                "inverted" | "reverse" => style.inverted = true,
                "strikethrough" => style.strikethrough = true,
                "none" => style = Style::default(),
                _ => {
                    let (is_foreground, value) = if let Some(rest) = token.strip_prefix("fg:") {
                        (Some(true), rest)
                    } else if let Some(rest) = token.strip_prefix("bg:") {
                        (Some(false), rest)
                    } else {
                        (None, token)
                    };
                    if value == "none" {
                        if let Some(true) = is_foreground {
                            style.fg = None;
                        } else if let Some(false) = is_foreground {
                            style.bg = None;
                        } else {
                            style = Style::default();
                        }
                        continue;
                    }
                    let Some(color) = Color::parse(value, palette) else {
                        continue;
                    };
                    match is_foreground {
                        Some(false) => style.bg = Some(color),
                        _ => style.fg = Some(color),
                    }
                }
            }
        }
        style
    }

    pub fn parse_plain(input: &str) -> Self {
        Self::parse(input, &Palette::default())
    }

    pub fn is_empty(&self) -> bool {
        self == &Style::default()
    }

    /// The SGR parameter list in canonical order.
    pub fn params(&self) -> Vec<String> {
        let mut params = Vec::new();
        if self.bold {
            params.push("1".into());
        }
        if self.dimmed {
            params.push("2".into());
        }
        if self.italic {
            params.push("3".into());
        }
        if self.underline {
            params.push("4".into());
        }
        if self.inverted {
            params.push("7".into());
        }
        if self.strikethrough {
            params.push("9".into());
        }
        if let Some(fg) = self.fg {
            params.push(fg.fg_param());
        }
        if let Some(bg) = self.bg {
            params.push(bg.bg_param());
        }
        params
    }

    /// The opening SGR escape, or the empty string for `none`.
    pub fn sgr(&self) -> String {
        let params = self.params();
        if params.is_empty() { String::new() } else { format!("\x1b[{}m", params.join(";")) }
    }

    /// Wraps `text` in the style, resetting afterwards.
    pub fn apply(&self, text: &str) -> String {
        if text.is_empty() || self.is_empty() {
            return text.to_owned();
        }
        format!("{}{}\x1b[0m", self.sgr(), text)
    }
}

/// Removes CSI and OSC escape sequences, returning the plain text.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\x1b' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '\x07' {
                        break;
                    }
                    if next == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

fn char_width(ch: char) -> usize {
    let code = ch as u32;
    if code < 0x20
        || code == 0x7f
        || (0x300..=0x36f).contains(&code)
        || (0xfe00..=0xfe0f).contains(&code)
    {
        return 0;
    }
    if (0x1100..=0x115f).contains(&code)
        || (0x2e80..=0xa4cf).contains(&code)
        || (0xac00..=0xd7a3).contains(&code)
        || (0xf900..=0xfaff).contains(&code)
        || (0xfe30..=0xfe4f).contains(&code)
        || (0xff00..=0xff60).contains(&code)
        || (0xffe0..=0xffe6).contains(&code)
        || (0x1f300..=0x1faff).contains(&code)
        || (0x20000..=0x3fffd).contains(&code)
    {
        return 2;
    }
    1
}

/// The visible width of an ANSI-styled string (all lines).
pub fn visible_width(input: &str) -> usize {
    strip_ansi(input).chars().map(char_width).sum()
}

/// The visible width of the last line of an ANSI-styled string.
pub fn visible_width_last_line(input: &str) -> usize {
    let plain = strip_ansi(input);
    plain.rsplit('\n').next().unwrap_or("").chars().map(char_width).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette() -> Palette {
        let config = StarshipConfig::from_toml(
            "palette = \"night\"\n[palettes.night]\nblue = \"#7aa2f7\"\npurple = \"#bb9af7\"\nred = \"#010203\"\nalias = \"blue\"\n",
        )
        .unwrap();
        Palette::from_config(&config)
    }

    #[test]
    fn compiles_all_attributes() {
        let style = Style::parse_plain("bold dimmed italic underline inverted strikethrough");
        assert_eq!(style.sgr(), "\x1b[1;2;3;4;7;9m");
        assert_eq!(style.apply("x"), "\x1b[1;2;3;4;7;9mx\x1b[0m");
        let style = Style::parse_plain("italic bold");
        assert_eq!(style.params(), ["1", "3"]);
    }

    #[test]
    fn compiles_24_bit_hex_and_background() {
        let style = Style::parse_plain("bold fg:#ff0000 bg:#00ff80");
        assert_eq!(style.sgr(), "\x1b[1;38;2;255;0;0;48;2;0;255;128m");
        assert_eq!(Style::parse_plain("fg:#abc").sgr(), "\x1b[38;2;170;187;204m");
        assert!(Style::parse_plain("fg:#gg0000").is_empty());
    }

    #[test]
    fn resolves_palette_colors_and_aliases() {
        let palette = palette();
        let style = Style::parse("bold fg:blue bg:purple", &palette);
        assert_eq!(style.sgr(), "\x1b[1;38;2;122;162;247;48;2;187;154;247m");
        let style = Style::parse("fg:alias", &palette);
        assert_eq!(style.sgr(), "\x1b[38;2;122;162;247m");
        // Palette key wins over ANSI named color of the same name.
        let style = Style::parse("fg:red", &palette);
        assert_eq!(style.sgr(), "\x1b[38;2;1;2;3m");
        let style = Style::parse("fg:not-a-color", &palette);
        assert!(style.is_empty(), "unknown palette/ANSI key is ignored gracefully");
    }

    #[test]
    fn compiles_named_ansi_and_256_index_colors() {
        assert_eq!(Style::parse_plain("fg:red bg:bright-blue").sgr(), "\x1b[31;104m");
        assert_eq!(Style::parse_plain("fg:magenta bg:white").sgr(), "\x1b[35;47m");
        assert_eq!(Style::parse_plain("fg:208 bg:17").sgr(), "\x1b[38;5;208;48;5;17m");
        assert_eq!(Style::parse_plain("red").sgr(), "\x1b[31m");
    }

    #[test]
    fn handles_none_inverted_and_unknown_tokens() {
        assert_eq!(Style::parse_plain("none").sgr(), "");
        assert_eq!(Style::parse_plain("none").apply("x"), "x");
        assert_eq!(Style::parse_plain("bold none fg:red").sgr(), "\x1b[31m");
        assert_eq!(Style::parse_plain("none bold").sgr(), "\x1b[1m");
        assert_eq!(Style::parse_plain("inverted").sgr(), "\x1b[7m");
        assert_eq!(Style::parse_plain("bogus fg:nonsense bold").sgr(), "\x1b[1m");
        assert_eq!(Style::parse_plain("fg:none bold").sgr(), "\x1b[1m");
    }

    #[test]
    fn strips_ansi_and_measures_visible_width() {
        let styled = "\x1b[1;38;2;255;0;0mhi\x1b[0m there";
        assert_eq!(strip_ansi(styled), "hi there");
        assert_eq!(visible_width(styled), 8);
        assert_eq!(visible_width("ab\ncd\x1b[31mef\x1b[0m"), 6);
        assert_eq!(visible_width_last_line("ab\ncd\x1b[31mef\x1b[0m"), 4);
        assert_eq!(visible_width("\x1b]0;title\x07ok"), 2);
    }
}
